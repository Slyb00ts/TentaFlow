// =============================================================================
// File: tentaflow-view-web/src/drafts/analytics/usage.rs
// Purpose: The same use counted three ways: by who asked, by the model and by
//          the server. One line opens beside the table with all that is known
//          about it. Prices of the models are set here too.
// =============================================================================

use std::rc::Rc;

use tentaflow_view::cards::{figures, Figure};
use tentaflow_view::chart::shares::{Shares, SharesMsg};
use tentaflow_view::chart::{Chart, ChartMsg, Plot, Shape};
use tentaflow_view::data::{Choice, Field, FieldKind, Id, Memory, Tone, Value};
use tentaflow_view::grid::{self, Column, Grid, Look, Options, Role, Select, View};
use tentaflow_view::node::{boxed, text};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::{beside, Size, Window};
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Say, Str};

use super::numbers::{chance, number, Span, ACCOUNTS, HOUR, MINUTE_OF_SPEECH, MODELS, PEOPLE, SERVERS};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum What {
    People,
    Models,
    Servers,
}

impl What {
    pub fn is(tab: &str) -> bool {
        matches!(tab, "people" | "models" | "servers" | "overview")
    }

    pub fn of(tab: &str) -> What {
        match tab {
            "models" => What::Models,
            "servers" => What::Servers,
            _ => What::People,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Who {
    People,
    Groups,
    Accounts,
}

#[derive(Clone, Debug)]
pub enum UsageMsg {
    Grid(grid::Msg),
    Chart(ChartMsg),
    Shares(SharesMsg),
    Prices,
    Priced(grid::Msg),
    Sized(f64),
    Close,
    Go(&'static str),
    Tell(&'static str),
}

/// What is known about one line of the table.
struct One {
    name: Str,
    about: Str,
    glyph: &'static str,
    chart: Nested<Chart>,
    shares: Option<Nested<Shares>>,
}

pub struct Usage {
    locale: Locale,
    what: What,
    who: Who,
    span: Span,
    grid: Nested<Grid>,
    one: Option<One>,
    wide: f64,
    prices: Option<Nested<Grid>>,
}

fn words(value: &str) -> Value {
    Value::Text(value.into())
}

fn money(value: Option<f64>) -> Value {
    value.map_or(Value::Missing, |value| Value::Number((value * 100.0).round() / 100.0))
}

fn options(label: &str, noun: &str) -> Options {
    Options { label: label.into(), on_phone: Some(View::List), search: true, sort: true, filter: true, resize: true, choose: true, select: Select::None, noun: Some(noun.into()), ..Options::default() }
}

impl Usage {
    pub fn new(what: What, span: Span, state: &str, locale: Locale) -> Usage {
        let has = |word: &str| state.split(',').any(|own| own == word);
        let who = if has("groups") { Who::Groups } else if has("accounts") { Who::Accounts } else { Who::People };
        let mut usage = Usage { grid: Nested::new("grid", Grid::new(Rc::new(Memory::new(Vec::new())), Vec::new(), Options::default(), locale.clone())), what, who, span, one: None, wide: 0.0, prices: None, locale };
        usage.lays();
        if has("one") {
            let one = match what { What::People => "Anna Kowalska", What::Models => "Qwen3 32B", What::Servers => "szpital-gpu" };
            usage.opens(one);
            usage.grid.stands(Some(Id::Text(one.into())));
        }
        if has("prices") {
            usage.prices = Some(Nested::new("prices", usage.price_list()));
        }
        usage
    }

    fn lays(&mut self) {
        let grid = match self.what {
            What::People => self.people(),
            What::Models => self.models(),
            What::Servers => self.servers(),
        };
        self.grid = Nested::new("grid", grid);
    }

    fn people(&self) -> Grid {
        let person = self.who == Who::People;
        let mut memory = Memory::new(vec![
            Field::new("who", match self.who { Who::People => "Osoba", Who::Groups => "Grupa", Who::Accounts => "Konto" }, if person { FieldKind::Person } else { FieldKind::Text }),
            Field::new("group", if self.who == Who::Accounts { "Rodzaj" } else { "Grupa" }, FieldKind::Text),
            number("asks", "Zapytania", 0, ""),
            number("tokens", "Tokeny", 0, ""),
            Field::new("speech", "Dyktowanie", FieldKind::Length),
            number("errors", "Błędy", 0, ""),
            number("cost", "Koszt", 2, "zł"),
            Field::new("last", "Ostatnio", FieldKind::Time { clock: true }),
        ])
        .read_only();
        let mut all: Vec<(&str, &str, f64, f64)> = if self.who == Who::Accounts { ACCOUNTS.to_vec() } else { PEOPLE.to_vec() };
        if self.who == Who::Groups {
            let mut groups: Vec<(&str, &str, f64, f64)> = Vec::new();
            for (_, group, share, speech) in all {
                match groups.iter_mut().find(|one| one.0 == group) {
                    Some(one) => (one.2, one.3) = (one.2 + share, one.3 + speech),
                    None => groups.push((group, "", share, speech)),
                }
            }
            all = groups;
        }
        for (at, (name, group, share, speech)) in all.into_iter().enumerate() {
            let asks = (self.span.asks() * share).round();
            memory.push(Id::Text(name.into()), vec![
                words(name),
                words(group),
                Value::Number(asks),
                Value::Number((self.span.tokens() * share).round()),
                if speech > 0.0 { Value::Number(speech * 1000.0 * self.span.asks() / 48_210.0) } else { Value::Missing },
                Value::Number((asks * 0.004 * chance(at, 32)).round()),
                money(Some(self.span.cost() * share)),
                Value::Time(self.span.now - (4 + at as i64 * at as i64 * 19) * 60_000),
            ]);
        }
        let mut columns = vec![Column::new("who", 200.0).grow(1.4).role(Role::Title)];
        if self.who != Who::Groups {
            columns.push(Column::new("group", 130.0).role(Role::Note));
        }
        columns.extend([
            Column::new("tokens", 210.0).grow(1.0).look(Look::Bar),
            Column::new("asks", 120.0).aside(),
            Column::new("speech", 120.0).aside().role(Role::Extra),
            Column::new("errors", 90.0).aside().role(Role::Extra),
            Column::new("cost", 100.0).aside(),
            Column::new("last", 130.0).look(Look::Moment).aside().role(Role::Extra),
        ]);
        let turns = [(Who::People, "people", "Osoby"), (Who::Groups, "groups", "Grupy"), (Who::Accounts, "accounts", "Konta techniczne")];
        let turns = (turns.iter().map(|(_, id, says)| ((*id).into(), (*says).into())).collect(), turns.iter().position(|(who, ..)| *who == self.who).unwrap_or(0));
        let own = options("Kto używa", match self.who { Who::People => "osoba|osoby|osób", Who::Groups => "grupa|grupy|grup", Who::Accounts => "konto|konta|kont" });
        Grid::new(Rc::new(memory), columns, Options { turns, ..own }, self.locale.clone())
    }

    fn models(&self) -> Grid {
        let mut memory = Memory::new(vec![
            Field::new("name", "Model", FieldKind::Text),
            Field::new("sort", "Do czego", FieldKind::Text),
            number("tokens", "Tokeny", 0, ""),
            number("asks", "Zapytania", 0, ""),
            Field::new("first", "Pierwsze słowo", FieldKind::Length),
            Field::new("slow", "Najwolniejsze", FieldKind::Length).about("Jedna odpowiedź na dwadzieścia zaczyna się później."),
            number("pace", "Pisanie", 0, "tokenów/s"),
            number("errors", "Błędy", 1, "%"),
            number("cost", "Koszt", 2, "zł"),
        ])
        .tree()
        .read_only();
        for one in &MODELS {
            let row = |name: &str, sort: &str, share: f64, slower: f64| {
                let time = |ms: f64| if ms > 0.0 { Value::Number((ms * slower).round()) } else { Value::Missing };
                vec![
                    words(name),
                    words(sort),
                    if one.share > 0.0 { Value::Number((self.span.tokens() * one.share * share).round()) } else { Value::Missing },
                    Value::Number((self.span.asks() * one.asks * share).round()),
                    time(one.first),
                    time(one.slow),
                    if one.pace > 0.0 { Value::Number((one.pace / slower).round()) } else { Value::Missing },
                    Value::Number(one.errors * 100.0),
                    money(self.span.cost_of(one).map(|cost| cost * share)),
                ]
            };
            let id = Id::Text(one.name.into());
            memory.push(id.clone(), row(one.name, one.sort, 1.0, 1.0));
            // One place is not worth opening.
            if one.on.len() > 1 {
                for (at, (server, engine, share)) in one.on.iter().enumerate() {
                    memory.push_under(&id, Id::Text(format!("{} {server}", one.name).into()), row(server, engine, *share, 0.94 + 0.2 * at as f64));
                }
            }
        }
        let columns = vec![
            Column::new("name", 200.0).grow(1.2).role(Role::Title),
            Column::new("sort", 125.0).role(Role::Note),
            Column::new("tokens", 210.0).grow(1.0).look(Look::Bar),
            Column::new("asks", 110.0).hidden().role(Role::Extra),
            Column::new("first", 140.0).aside(),
            Column::new("slow", 135.0).aside().role(Role::Extra),
            Column::new("pace", 165.0).aside().role(Role::Extra),
            Column::new("errors", 100.0).aside(),
            Column::new("cost", 100.0).aside(),
        ];
        Grid::new(Rc::new(memory), columns, Options { on_phone: Some(View::Tree), ..options("Modele", "model|modele|modeli") }, self.locale.clone())
    }

    fn servers(&self) -> Grid {
        let states = [Choice::new("on", "działa", Tone::Good), Choice::new("off", "wyłączony", Tone::Plain), Choice::new("warn", "wolno odpowiada", Tone::Warn)];
        let mut memory = Memory::new(vec![
            Field::new("name", "Serwer i serwis", FieldKind::Text),
            Field::new("about", "Sprzęt albo silnik", FieldKind::Text),
            Field::new("state", "Stan", FieldKind::Choice(states.into())),
            number("tokens", "Tokeny", 0, ""),
            number("asks", "Zapytania", 0, ""),
            Field::new("first", "Pierwsze słowo", FieldKind::Length),
            number("errors", "Błędy", 1, "%"),
            Field::new("last", "Ostatnio", FieldKind::Time { clock: true }),
        ])
        .tree()
        .read_only();
        for server in &SERVERS {
            let id = Id::Text(server.name.into());
            let own: Vec<_> = MODELS.iter().flat_map(|model| model.on.iter().filter(|on| on.0 == server.name).map(move |on| (model, on.1, on.2))).collect();
            let asks: f64 = own.iter().map(|(model, _, share)| model.asks * share).sum();
            let count = |share: f64| if server.here { Value::Number(share.round()) } else { Value::Missing };
            memory.push(id.clone(), vec![
                words(server.name),
                words(server.about),
                words(if server.here { "on" } else { "off" }),
                count(self.span.tokens() * server.share),
                count(self.span.asks() * asks),
                if server.here { Value::Number(310.0 + 45.0 * chance(server.name.len(), 40)) } else { Value::Missing },
                if server.here { Value::Number(if server.name == "szpital-02" { 1.9 } else { 0.2 }) } else { Value::Missing },
                Value::Time(if server.here { self.span.now - 60_000 } else { self.span.now - 52 * HOUR }),
            ]);
            for (model, engine, share) in own {
                memory.push_under(&id, Id::Text(format!("{} {}", server.name, model.name).into()), vec![
                    words(model.name),
                    words(engine),
                    words(if model.slow > 1800.0 { "warn" } else { "on" }),
                    if model.share > 0.0 { Value::Number((self.span.tokens() * model.share * share).round()) } else { Value::Missing },
                    Value::Number((self.span.asks() * model.asks * share).round()),
                    if model.first > 0.0 { Value::Number(model.first) } else { Value::Missing },
                    Value::Number(model.errors * 100.0),
                    Value::Time(self.span.now - 60_000),
                ]);
            }
        }
        let columns = vec![
            Column::new("name", 200.0).grow(1.0).role(Role::Title),
            Column::new("about", 290.0).grow(0.8).aside().role(Role::Note),
            Column::new("state", 145.0).role(Role::State),
            Column::new("tokens", 200.0).grow(0.8).look(Look::Bar),
            Column::new("asks", 120.0).aside(),
            Column::new("first", 140.0).aside().role(Role::Extra),
            Column::new("errors", 100.0).aside().role(Role::Extra),
            Column::new("last", 130.0).look(Look::Moment).hidden().role(Role::Extra),
        ];
        let mut grid = Grid::new(Rc::new(memory), columns, Options { on_phone: Some(View::Tree), ..options("Serwery", "serwer|serwery|serwerów") }, self.locale.clone());
        grid.feed().open_at_first([Id::Text("szpital-gpu".into())]);
        grid
    }

    fn price_list(&self) -> Grid {
        let mut memory = Memory::new(vec![
            Field::new("name", "Model", FieldKind::Text).given(),
            number("read", "Przeczytane", 2, "zł").about("Za milion tokenów."),
            number("wrote", "Napisane", 2, "zł").about("Za milion tokenów."),
            number("speech", "Mowa", 2, "zł").about("Za minutę nagrania."),
            number("image", "Obraz", 2, "zł").about("Za jeden utworzony obraz."),
        ]);
        for one in &MODELS {
            let speaks = one.sort == "Mowa";
            let price = |value: Option<f64>| value.filter(|value| *value > 0.0).map_or(Value::Missing, Value::Number);
            memory.push(Id::Text(one.name.into()), vec![words(one.name), price(one.price.map(|price| price.0)), price(one.price.map(|price| price.1)), if speaks { Value::Number(MINUTE_OF_SPEECH) } else { Value::Missing }, Value::Missing]);
        }
        let columns = vec![Column::new("name", 190.0).grow(1.0).role(Role::Title), Column::new("read", 120.0), Column::new("wrote", 120.0), Column::new("speech", 110.0), Column::new("image", 110.0)];
        Grid::new(Rc::new(memory), columns, Options { label: "Cennik".into(), on_phone: Some(View::List), edit: true, bare: true, ..Options::default() }, self.locale.clone())
    }

    fn opens(&mut self, id: &str) {
        let l = &self.locale;
        let (at, weights) = self.span.parts(l);
        let model = MODELS.iter().find(|one| one.name == id);
        let server = SERVERS.iter().find(|one| one.name == id);
        let person = PEOPLE.iter().chain(&ACCOUNTS).find(|one| one.0 == id);
        let tokens = |share: f64| {
            let values = weights.iter().enumerate().map(|(at, weight)| Some((self.span.tokens() * share * weight * (0.7 + 0.6 * chance(at, id.len()))).round()));
            Plot::new(Shape::Bars, self.span.axis(), number("tokens", "Tokeny", 0, "")).at(at.clone()).high(150.0).series("tokens", "Tokeny", values)
        };
        let shares = |all: Vec<(&str, f64)>| {
            let parts = all.into_iter().map(|(name, share)| (Str::from(name), Str::from(name), (self.span.tokens() * share).round())).collect();
            Some(Nested::new("shares", Shares::new(number("tokens", "Tokeny", 0, ""), parts, l.clone())))
        };
        let (plot, shares, glyph, about) = match (model, server) {
            (Some(model), _) if model.first > 0.0 => {
                let times = |usual: f64, salt: usize| weights.iter().enumerate().map(|(at, _)| Some((usual * (0.86 + 0.3 * chance(at, salt))).round())).collect::<Vec<_>>();
                let plot = Plot::new(Shape::Line, self.span.axis(), Field::new("first", "Pierwsze słowo", FieldKind::Length)).at(at.clone()).high(150.0).series("usual", "Zwykle", times(model.first, 51)).series("slow", "Najwolniejsze", times(model.slow, 52));
                (plot, shares(PEOPLE.iter().chain(&ACCOUNTS).map(|one| (one.0, one.2 * model.share)).collect()), "brain", model.sort)
            }
            (Some(model), _) => (tokens(model.share), shares(PEOPLE.iter().chain(&ACCOUNTS).map(|one| (one.0, one.2 * model.share)).collect()), "brain", model.sort),
            (_, Some(server)) => (tokens(server.share), None, "host", server.about),
            _ => {
                let share = person.map_or(0.1, |one| one.2);
                (tokens(share), shares(MODELS.iter().map(|one| (one.name, one.share * share)).collect()), if self.who == Who::Accounts { "key" } else { "user" }, person.map_or("Grupa", |one| one.1))
            }
        };
        self.one = Some(One { name: id.into(), about: about.into(), glyph, chart: Nested::new("chart", Chart::new(plot, l.clone())), shares });
    }

    fn chosen(&self, one: &One) -> Window<UsageMsg> {
        let l = &self.locale;
        let model = MODELS.iter().find(|own| own.name == &*one.name);
        let server = SERVERS.iter().find(|own| own.name == &*one.name);
        let share = PEOPLE.iter().chain(&ACCOUNTS).find(|own| own.0 == &*one.name).map_or(0.1, |own| own.2);
        let figure = |name: &str, says: String| Figure::new(name, &says).node();
        let mut body = Vec::new();
        let mut foot = Vec::new();
        match (model, server) {
            (Some(model), _) => {
                body.push(figures([
                    if model.first > 0.0 { figure("Pierwsze słowo", l.length(model.first)) } else { figure("Zapytania", l.number(self.span.asks() * model.asks, 0)) },
                    if model.pace > 0.0 { figure("Pisanie", format!("{} tokenów/s", l.number(model.pace, 0))) } else { figure("Serwery", model.on.len().to_string()) },
                    figure("Błędy", format!("{}%", l.number(model.errors * 100.0, 1))),
                ]));
                body.push(match model.price {
                    Some((read, wrote)) => parts::facts([
                        ("Koszt".into(), text("", format!("{} zł", l.number(self.span.cost_of(model).unwrap_or(0.0), 2)))),
                        ("Cena".into(), text("", if model.sort == "Mowa" { format!("{} zł za minutę", l.number(MINUTE_OF_SPEECH, 2)) } else { format!("{} zł i {} zł za milion tokenów", l.number(read, 2), l.number(wrote, 2)) })),
                    ]),
                    None => parts::note(Tone::Warn, "Nie ma ceny".into(), "Kosztu tego modelu nie ma w żadnym podsumowaniu.".into(), Some(Button::new("Ustaw cenę").small().sends(UsageMsg::Prices))),
                });
                body.push(parts::part(if model.first > 0.0 { "Jak długo czeka się na pierwsze słowo" } else { "W czasie" }, "", one.chart.view(UsageMsg::Chart)));
                foot.push(Button::new("Cennik").icon("wallet").sends(UsageMsg::Prices));
            }
            (_, Some(server)) => {
                let own: Vec<_> = MODELS.iter().filter(|model| model.on.iter().any(|on| on.0 == server.name)).collect();
                body.push(figures([figure("Tokeny", l.about(self.span.tokens() * server.share)), figure("Serwisy", own.len().to_string()), figure("Działa od", "18 dni".into())]));
                body.push(parts::part("W czasie", "", one.chart.view(UsageMsg::Chart)));
                body.push(parts::part("Serwisy", "", things("Serwisy", own.into_iter().map(|model| {
                    let slow = model.slow > 1800.0;
                    Thing::new(model.name, parts::tile("brain", Tone::Accent, ""), model.name, model.sort).state(if slow { parts::state(Tone::Warn, "wolno odpowiada".into()) } else { parts::state(Tone::Good, "działa".into()) })
                }))));
                foot.push(Button::new("Zmierz ten serwer").icon("gauge").weight(Weight::Main).sends(UsageMsg::Tell("measure")));
            }
            _ => {
                body.push(figures([
                    figure("Tokeny", l.about(self.span.tokens() * share)),
                    figure("Zapytania", l.number(self.span.asks() * share, 0)),
                    figure("Koszt", format!("{} zł", l.number(self.span.cost() * share, 2))),
                ]));
                let used = (share * 4.1).min(0.97);
                let tone = if used > 0.8 { Tone::Warn } else { Tone::Accent };
                body.push(parts::part("Limit na miesiąc", format!("{}% z {}", l.number(used * 100.0, 0), l.about((self.span.tokens() * share / used / 1e6).round() * 1e6)), parts::progress(used, tone, "Limit na miesiąc".into())));
                body.push(parts::part("W czasie", "", one.chart.view(UsageMsg::Chart)));
                foot.push(Button::new("Limity").icon("gauge").sends(UsageMsg::Go("limits")));
                foot.push(Button::new("Pokaż w Zdarzeniach").icon("activity").sends(UsageMsg::Tell("events")));
            }
        }
        if let Some(shares) = &one.shares {
            body.push(parts::part(if model.is_some() { "Kto go używa" } else { "Jakich modeli używa" }, "", shares.view(UsageMsg::Shares)));
        }
        let mut window = Window::new("one", one.name.clone()).icon(one.glyph).child(text("tv-hint", one.about.clone()));
        window.body.extend(body);
        window.foot(foot)
    }
}

impl Control for Usage {
    type Msg = UsageMsg;

    fn view(&self) -> Node<UsageMsg> {
        let above = match self.what {
            What::Models => Some(parts::note(Tone::Warn, "Gemma 4 27B nie ma ceny".into(), "Dlatego koszt jest pokazany bez tego modelu.".into(), Some(Button::new("Cennik").icon("wallet").small().sends(UsageMsg::Prices)))),
            _ => None,
        };
        let prices = self.prices.as_ref().map(|prices| {
            Window::new("prices", "Cennik")
                .icon("wallet")
                .size(Size::Wide)
                .child(text("tv-hint", "Naciśnij kwotę, żeby ją zmienić. Tokeny są za milion, mowa za minutę, obraz za sztukę."))
                .child(prices.view(UsageMsg::Priced))
                .foot([Button::new("Gotowe").weight(Weight::Main).sends(UsageMsg::Close)])
                .node(&self.locale, UsageMsg::Close)
        });
        let (list, over) = beside(&self.locale, self.wide, self.grid.view(UsageMsg::Grid), None, self.one.as_ref().map(|one| self.chosen(one)), UsageMsg::Sized, UsageMsg::Close);
        boxed("").child(parts::stack(above.into_iter().chain([list]))).maybe(over.filter(|_| prices.is_none())).maybe(prices)
    }

    fn update(&mut self, message: UsageMsg, cx: &mut Cx<UsageMsg>) {
        match message {
            UsageMsg::Grid(message) => {
                for (name, data) in self.grid.update(message, cx, UsageMsg::Grid) {
                    if let ("turn", Some((_, Value::Text(id)))) = (name, data.first()) {
                        self.who = match &**id { "groups" => Who::Groups, "accounts" => Who::Accounts, _ => Who::People };
                        return self.lays();
                    }
                    if let ("open", Some((_, Value::Text(id)))) = (name, data.first()) {
                        self.grid.stands(Some(Id::Text(id.clone())));
                        // A model on a server is told about on the page of the model.
                        let id = MODELS.iter().find(|model| id.starts_with(model.name) || self.what == What::Servers && id.ends_with(model.name)).map_or(id.clone(), |model| model.name.into());
                        self.opens(&id);
                    }
                }
            }
            UsageMsg::Chart(message) => {
                if let Some(one) = &mut self.one {
                    one.chart.update(message, cx, UsageMsg::Chart);
                }
            }
            UsageMsg::Shares(message) => {
                if let Some(shares) = self.one.as_mut().and_then(|one| one.shares.as_mut()) {
                    shares.update(message, cx, UsageMsg::Shares);
                }
            }
            UsageMsg::Sized(wide) => {
                cx.draw = wide != self.wide;
                self.wide = wide;
            }
            UsageMsg::Prices => self.prices = Some(Nested::new("prices", self.price_list())),
            UsageMsg::Priced(message) => {
                if let Some(prices) = &mut self.prices {
                    prices.update(message, cx, UsageMsg::Priced);
                }
            }
            UsageMsg::Close => {
                if self.prices.take().is_none() {
                    self.one = None;
                    self.grid.stands(None);
                }
            }
            UsageMsg::Go(tab) => cx.emit("tab", vec![("id".into(), Value::Text(tab.into()))]),
            UsageMsg::Tell("events") => cx.say(Say::good("Otworzą się Zdarzenia tej osoby")),
            UsageMsg::Tell(name) => cx.emit(name, Vec::new()),
        }
    }
}
