// =============================================================================
// File: tentaflow-view-web/src/drafts/structure/mod.rs
// Purpose: Who works where and under whom: the chart, the people, who is away,
//          what will change and the words the structure is made of. A change is
//          laid out as a draft first and saved all at once.
// =============================================================================

mod away;
mod begin;
mod data;
mod details;
mod edit;
mod leaves;
mod people;
mod plans;
mod roles;
mod sees;

use std::rc::Rc;

use tentaflow_view::data::{Choice, Field, FieldKind, Tone, Value};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::frame::Family;
use tentaflow_view::head::{page, tabs, Head, Tab};
use tentaflow_view::node::{boxed, text, On};
use tentaflow_view::org::{Org, OrgMsg, Post};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::people::{Sort, Who};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::toasts::{Toasts, ToastsMsg};
use tentaflow_view::windows::{beside, menu, Size, Window};
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Say, Str, Told};

use away::{Absences, AbsencesMsg, Days, DaysMsg};
use begin::{Begin, BeginMsg, From};
use data::{Firm, WITHOUT};
use edit::{Edit, EditMsg};
use leaves::{Leaves, LeavesMsg};
use people::{Everybody, EverybodyMsg};
use plans::{Plan, PlanMsg, Plans, PlansMsg};
use roles::{Roles, RolesMsg};
use sees::{Sees, SeesMsg};

/// Units or people, on the chart.
const TURNS: [(&str, &str); 2] = [("units", "Jednostki"), ("people", "Osoby")];

#[derive(Clone, Debug, PartialEq)]
pub enum Open {
    Nothing,
    Days,
    OtherDay,
    More,
    Warnings,
    Seat(Str),
    Unit(Str),
}

#[derive(Clone, Debug)]
pub enum StructureMsg {
    Go(Str),
    Open(Open),
    /// By the name, from a list of names.
    Person(&'static str),
    Sized(f64),
    Day(Option<Str>),
    Dated(FormMsg),
    ToDay,
    /// Starts a draft; with a way to begin it when there is nothing yet.
    Change(Option<From>),
    Export(Option<Str>),
    Away(Str, bool),
    Leaves(Str),
    Sees(Str),
    Org(OrgMsg),
    People(EverybodyMsg),
    Absences(AbsencesMsg),
    Days(DaysMsg),
    Leaving(LeavesMsg),
    Seen(SeesMsg),
    Begin(BeginMsg),
    Plans(PlansMsg),
    Plan(PlanMsg),
    Roles(RolesMsg),
    Edit(EditMsg),
    Toasts(ToastsMsg),
}

pub struct Structure {
    locale: Locale,
    now: i64,
    tab: Str,
    firm: Firm,
    empty: bool,
    persons: bool,
    /// Another day than today is shown, by its name.
    day: Option<Str>,
    open: Open,
    wide: f64,
    dated: Form,
    org: Nested<Org>,
    people: Nested<Everybody>,
    absences: Nested<Absences>,
    plans: Nested<Plans>,
    roles: Nested<Roles>,
    plan: Option<Nested<Plan>>,
    edit: Option<Nested<Edit>>,
    days: Option<Nested<Days>>,
    leaves: Option<Nested<Leaves>>,
    sees: Option<Nested<Sees>>,
    begin: Option<Nested<Begin>>,
    toasts: Toasts<StructureMsg>,
}

/// One of these, by its name.
fn one_of<S: AsRef<str>>(names: impl IntoIterator<Item = S>) -> FieldKind {
    FieldKind::Choice(names.into_iter().map(|name| Choice::new(name.as_ref(), name.as_ref(), Tone::Plain)).collect::<Vec<_>>().into())
}

/// Everybody there is to choose from, with the post they have.
fn everybody(firm: &Firm, locale: &Locale, today: i64) -> Vec<Who> {
    let with = firm.seats.iter().filter(|seat| !seat.who.is_empty()).map(|seat| {
        let who = Who::new(seat.who.clone(), seat.who.clone(), format!("{}, {}", seat.title, firm.unit(&seat.unit).map_or("", |unit| &unit.name))).sort(Sort::Person);
        match data::away(&seat.who, today) {
            Some(last) => who.away(locale.midnight(last + 1)),
            None => who,
        }
    });
    with.chain(WITHOUT.iter().map(|(who, about)| Who::new(*who, *who, *about))).collect()
}

fn chart(firm: &Firm, persons: bool, locale: &Locale, today: i64) -> Rc<Vec<Post>> {
    Rc::new(if persons { firm.as_people(locale, today) } else { firm.as_units() })
}

/// What a window that stands over any tab said: whether it is over, and what to say.
fn over(told: &[Told]) -> Option<Option<Str>> {
    let (_, data) = told.iter().find(|(name, _)| matches!(*name, "close" | "done"))?;
    Some(data.first().and_then(|(_, value)| value.text()).map(Str::from))
}

impl Structure {
    /// `state` names the tab and what is open: `chart,unit`, `draft,save`, `away,new`.
    pub fn new(locale: Locale, now: i64, state: &str) -> Structure {
        let has = |word: &str| state.split(',').any(|own| own == word);
        let today = locale.day_of(now);
        let tab = ["people", "away", "plans", "roles"].into_iter().find(|id| has(id)).unwrap_or("chart");
        let firm = Firm::new();
        let mut structure = Structure {
            now,
            tab: tab.into(),
            empty: has("empty"),
            persons: has("persons"),
            day: has("day").then(|| "1 stycznia 2027".into()),
            open: Open::Nothing,
            wide: 0.0,
            dated: Form::new("dated", Vec::new().into(), locale.clone()),
            org: Nested::new("org", Org::new(locale.clone(), "")),
            people: Nested::new("people", Everybody::new(&firm, today, locale.clone())),
            absences: Nested::new("away", Absences::new(today, locale.clone())),
            plans: Nested::new("plans", Plans::new(now, state, locale.clone())),
            roles: Nested::new("roles", Roles::new(&firm, state, locale.clone())),
            plan: (has("plans") && (has("one") || has("reject"))).then(|| Nested::new("plan", Plan::new(state, today, locale.clone()))),
            edit: has("draft").then(|| Nested::new("edit", Edit::new(state, today, locale.clone()))),
            days: None,
            leaves: has("leaves").then(|| Nested::new("leaves", Leaves::new("Marek Nowak", state, &firm, today, locale.clone()))),
            sees: has("sees").then(|| Nested::new("sees", Sees::new("Anna Kowalska", locale.clone()))),
            begin: has("export").then(|| Nested::new("begin", Begin::new(From::Export(None), state, locale.clone()))),
            toasts: Toasts::new(locale.clone()),
            firm,
            locale,
        };
        structure.lays();
        if tab == "away" && (has("new") || has("cover")) {
            structure.days = Some(Nested::new("days", Days::new(has("cover"), has("new").then_some("Zofia Baran"), &structure.firm, today, structure.locale.clone())));
        }
        structure.open = if has("warnings") { Open::Warnings } else if has("seat") { Open::Seat("p8".into()) } else if has("unit") { Open::Unit("tk".into()) } else if has("days") { Open::Days } else if has("more") { Open::More } else { Open::Nothing };
        structure
    }

    fn today(&self) -> i64 {
        self.locale.day_of(self.now)
    }

    /// The chart anew: of units or people, of today or of another day.
    fn lays(&mut self) {
        let firm = if self.day.is_some() { Firm::planned() } else { self.firm.clone() };
        let posts = chart(&firm, self.persons, &self.locale, self.today());
        let org = Org::new(self.locale.clone(), "Struktura organizacyjna").quiet().turns(&TURNS, usize::from(self.persons));
        self.org = Nested::new("org", org.with(&posts));
    }

    /// What somebody should look at, and in which unit it is.
    fn warnings(&self) -> [(&'static str, &'static str, &'static str); 3] {
        [
            ("Zakupy: nie ma kierownika", "Sprawy z tego działu idą od razu do dyrektora administracyjnego.", "zak"),
            ("Oddział Chirurgii: nikt nie zastępuje kierownika", "Gdy nie ma Beaty Sarny, sprawy idą do dyrektora medycznego.", "chi"),
            ("2 osoby bez stanowiska", "Natalia Żuk i Szymon Bąk mają konta, ale nie ma ich na schemacie.", ""),
        ]
    }

    fn starts(&self) -> Node<StructureMsg> {
        let start = |from: From, glyph, tone, name: &'static str, says: &'static str| parts::way(parts::tile(glyph, tone, ""), name, says, StructureMsg::Change(Some(from)));
        boxed("tv-stack")
            .child(parts::nothing("sitemap", "Struktura nie jest jeszcze ułożona".into(), "Wybierz, od czego zacząć. Wszystko można potem zmienić.".into(), None))
            .child(parts::beside(
                220,
                [
                    start(From::Template, "layers", Tone::Data(1), "Gotowy układ", "Szpital albo firma. Podmieniasz nazwy i dopisujesz osoby."),
                    start(From::Paste, "list", Tone::Data(2), "Wklej listę", "Wcięcia tworzą drzewo, po dwukropku wpisujesz osobę."),
                    start(From::Import, "upload", Tone::Data(3), "Wczytaj plik", "CSV albo Excel, na przykład z programu kadrowego."),
                    start(From::Nothing, "plus", Tone::Data(4), "Od zera", "Jedna karta, resztę dodajesz po kolei."),
                ],
            ))
    }

    fn window(&self) -> Option<Node<StructureMsg>> {
        let l = &self.locale;
        Some(match &self.open {
            Open::Nothing | Open::Seat(_) | Open::Unit(_) => return None,
            Open::Days => {
                let days: [(&str, &str); 3] = [("1 stycznia 2027", "Zespół Badań Klinicznych"), ("1 października 2026", "osobna Pracownia MR"), ("1 marca 2026", "pierwszy zapis")];
                let line = |day: Option<&str>, label: String| {
                    let on = self.day.as_deref() == day;
                    parts::item(Some(if on { "check" } else { "calendar" }), label, if on { "is-on" } else { "" }).sends(On::Press, StructureMsg::Day(day.map(Str::from)))
                };
                menu("days", "Struktura na dzień", StructureMsg::Open(Open::Nothing))
                    .child(line(None, "Dziś".into()))
                    .all(days.map(|(day, what)| line(Some(day), format!("{day}, {what}"))))
                    .child(parts::item(Some("clock"), "Inny dzień…", "").sends(On::Press, StructureMsg::Open(Open::OtherDay)))
            }
            Open::OtherDay => Window::new("day", "Struktura na dzień")
                .icon("calendar")
                .size(Size::Small)
                .child(self.dated.view(None).map(StructureMsg::Dated))
                .foot([Button::new("Anuluj").weight(Weight::Quiet).sends(StructureMsg::Open(Open::Nothing)), Button::new("Pokaż").weight(Weight::Main).sends(StructureMsg::ToDay)])
                .enter(StructureMsg::ToDay)
                .node(l, StructureMsg::Open(Open::Nothing)),
            Open::More => menu("page-more", "Więcej", StructureMsg::Open(Open::Nothing))
                .child(parts::item(Some("download"), "Eksport…", "").sends(On::Press, StructureMsg::Export(None)))
                .child(parts::item(Some("maximize"), "Pokaz na pełnym ekranie", "").sends(On::Press, StructureMsg::Open(Open::Nothing))),
            Open::Warnings => Window::new("warnings", "Do poprawienia")
                .icon("alert")
                .child(things("Do poprawienia", self.warnings().map(|(what, says, unit)| {
                    let line = Thing::new(what, parts::tile("alert", Tone::Warn, ""), what, says);
                    if unit.is_empty() { line.opens(StructureMsg::Go("people".into())) } else { line.opens(StructureMsg::Open(Open::Unit(unit.into()))) }
                })))
                .child(text("tv-hint", "Nic nie jest zablokowane, sprawy idą wtedy poziom wyżej."))
                .foot([Button::new("Popraw").icon("edit").weight(Weight::Main).sends(StructureMsg::Change(None))])
                .node(l, StructureMsg::Open(Open::Nothing)),
        })
    }

    /// The person or the unit that was opened, beside where it was opened.
    fn chosen(&self) -> Option<Window<StructureMsg>> {
        match &self.open {
            Open::Seat(id) => details::seat(&self.firm, id, self.today(), &self.locale),
            Open::Unit(id) => details::unit(&self.firm, id, self.today(), &self.locale),
            _ => None,
        }
    }

    fn body(&self) -> Node<StructureMsg> {
        match &*self.tab {
            "people" => self.people.view(StructureMsg::People),
            "away" => self.absences.view(StructureMsg::Absences),
            "plans" => self.plans.view(StructureMsg::Plans),
            "roles" => self.roles.view(StructureMsg::Roles),
            _ if self.empty => self.starts(),
            _ => self.org.view(StructureMsg::Org),
        }
    }

    fn does(&self) -> Vec<Node<StructureMsg>> {
        let change = || Button::new("Zmień strukturę").icon("edit").weight(Weight::Main).sends(StructureMsg::Change(None));
        match &*self.tab {
            "chart" if self.empty => Vec::new(),
            "chart" => vec![
                Button::new(self.day.clone().unwrap_or("Dziś".into())).icon("calendar").after("chevron-down").on(self.day.is_some()).sends(StructureMsg::Open(Open::Days)).key("days").attr("aria-haspopup", "menu"),
                Button::new("3 uwagi").icon("alert").brief().sends(StructureMsg::Open(Open::Warnings)),
                Button::new("Więcej").icon("more").bare().sends(StructureMsg::Open(Open::More)).key("page-more").attr("aria-haspopup", "menu"),
                change(),
            ],
            "people" => vec![Button::new("Eksport").icon("download").bare().sends(StructureMsg::Export(None)), change()],
            "away" => vec![Button::new("Dodaj zastępstwo").icon("users").brief().sends(StructureMsg::Away("".into(), true)), Button::new("Dodaj nieobecność").icon("plus").weight(Weight::Main).sends(StructureMsg::Away("".into(), false))],
            "plans" => vec![Button::new("Zaplanuj zmianę").icon("plus").weight(Weight::Main).sends(StructureMsg::Change(None))],
            _ => vec![Button::new("Nowa rola").icon("plus").weight(Weight::Main).sends(StructureMsg::Roles(RolesMsg::Role(None)))],
        }
    }

    /// Opens somebody or something, and marks it where it is on the screen.
    fn tells(&mut self, open: Open, cx: &mut Cx<StructureMsg>) {
        let seat = if let Open::Seat(id) = &open { self.firm.seat(id) } else { None };
        let card = match (&open, seat) {
            (Open::Unit(id), _) => Some(id.clone()),
            (_, Some(seat)) => Some(if self.persons { seat.id.clone() } else { seat.unit.clone() }),
            _ => None,
        };
        self.people.stands(seat.map(|seat| &*seat.id));
        let had = self.org.chosen().map(|own| own.id.clone());
        if card != had {
            drop(self.org.update(card.map_or(OrgMsg::Leave, OrgMsg::Choose), cx, StructureMsg::Org));
        }
        self.open = open;
    }

    fn follow(&mut self, told: Vec<Told>, cx: &mut Cx<StructureMsg>) {
        for (name, data) in told {
            let says = |at: usize| data.get(at).and_then(|(_, value)| value.text()).unwrap_or("").to_owned();
            let id: Str = says(0).into();
            match name {
                "open" | "choose" => {
                    let open = if self.firm.unit(&id).is_some() { Open::Unit(id) } else { Open::Seat(id) };
                    self.tells(open, cx);
                }
                "leave" => self.open = Open::Nothing,
                "turn" => {
                    self.persons = &*id == "people";
                    self.lays();
                }
                "change" => self.update(StructureMsg::Change(None), cx),
                "plan" => self.plan = Some(Nested::new("plan", Plan::new("", self.today(), self.locale.clone()))),
                "back" => (self.plan, self.edit) = (None, None),
                "saved" => {
                    (self.plan, self.edit, self.tab) = (None, None, "plans".into());
                    cx.say(Say::good(id));
                }
                _ => {}
            }
        }
    }
}

impl Control for Structure {
    type Msg = StructureMsg;

    fn view(&self) -> Node<StructureMsg> {
        let toasts = self.toasts.view(StructureMsg::Toasts);
        if let Some(edit) = &self.edit {
            return boxed("").child(edit.view(StructureMsg::Edit).key("edit")).child(toasts);
        }
        if let Some(plan) = &self.plan {
            return boxed("").child(plan.view(StructureMsg::Plan).key("plan")).child(toasts);
        }
        let all = [
            Tab::new("chart", "Schemat"),
            Tab::new("people", "Osoby"),
            Tab::new("away", "Nieobecności"),
            Tab::new("plans", "Zmiany").count(1),
            Tab::new("roles", "Role i rodzaje jednostek"),
        ];
        let head = Head::new("Struktura organizacyjna").icon("sitemap", Family::Work).does(self.does());
        let head = if self.empty { head } else { head.tabs(tabs("Struktura organizacyjna", &all, &self.tab, StructureMsg::Go)) };
        let tall = matches!(&*self.tab, "chart" | "people" | "away") && !self.empty;
        let head = if tall { head.tall() } else { head.wide() };
        let day = self.day.as_ref().filter(|_| &*self.tab == "chart").map(|day| {
            parts::note(Tone::Info, format!("Struktura na {day}").into(), "Po zatwierdzonych zmianach. Karty, które się zmienią, mają kropkę.".into(), Some(Button::new("Wróć do dziś").small().sends(StructureMsg::Day(None))))
        });
        let body = self.body().key(self.tab.clone());
        let rest = (&*self.tab == "away").then(|| away::now(self.today(), &self.locale).key("now"));
        let (body, chosen) = if tall { beside(&self.locale, self.wide, body, rest, self.chosen(), StructureMsg::Sized, StructureMsg::Open(Open::Nothing)) } else { (body, None) };
        let above = self
            .begin
            .as_ref()
            .map(|begin| begin.view(StructureMsg::Begin))
            .or_else(|| self.sees.as_ref().map(|sees| sees.view(StructureMsg::Seen)))
            .or_else(|| self.leaves.as_ref().map(|leaves| leaves.view(StructureMsg::Leaving)))
            .or_else(|| self.days.as_ref().map(|days| days.view(StructureMsg::Days)))
            .or_else(|| self.window())
            .or(chosen);
        boxed("").child(page(head, day.into_iter().chain([body]))).maybe(above).child(toasts)
    }

    fn update(&mut self, message: StructureMsg, cx: &mut Cx<StructureMsg>) {
        let today = self.today();
        /// A window over any tab: it says when it is over.
        macro_rules! above {
            ($window:ident, $message:expr, $wrap:expr) => {{
                let Some(window) = &mut self.$window else { return };
                let told = window.update($message, cx, $wrap);
                if let Some(says) = over(&told) {
                    self.$window = None;
                    if let Some(says) = says {
                        cx.say(Say::good(says));
                    }
                }
                Vec::new()
            }};
        }
        let told = match message {
            StructureMsg::Go(tab) => {
                (self.tab, self.open) = (tab, Open::Nothing);
                return;
            }
            StructureMsg::Open(open) => {
                if open == Open::OtherDay {
                    self.dated = Form::new("dated", vec![Field::new("day", "Dzień", FieldKind::Time { clock: false }).required()].into(), self.locale.clone()).with("day", Value::Time(self.now));
                }
                return self.tells(open, cx);
            }
            StructureMsg::Person(who) => {
                let open = self.firm.of_person(who).map_or(Open::Nothing, |seat| Open::Seat(seat.id.clone()));
                return self.tells(open, cx);
            }
            StructureMsg::Sized(wide) => {
                cx.draw = wide != self.wide;
                return self.wide = wide;
            }
            StructureMsg::Day(day) => {
                (self.day, self.open) = (day, Open::Nothing);
                return self.lays();
            }
            StructureMsg::Dated(message) => return cx.inside(StructureMsg::Dated, |cx| self.dated.update(message, cx)),
            StructureMsg::ToDay => {
                let Some(values) = self.dated.read(None, cx) else { return };
                let Some((_, Value::Time(day))) = values.first() else { return };
                (self.day, self.open) = (Some(self.locale.short_day(self.locale.day_of(*day)).into()), Open::Nothing);
                return self.lays();
            }
            StructureMsg::Change(from) => {
                let mut edit = Edit::new("", today, self.locale.clone());
                if let Some(from) = from {
                    edit.begins(from);
                }
                (self.edit, self.open) = (Some(Nested::new("edit", edit)), Open::Nothing);
                return;
            }
            StructureMsg::Export(unit) => {
                let name = unit.and_then(|id| self.firm.unit(&id)).map(|unit| unit.name.clone());
                (self.begin, self.open) = (Some(Nested::new("begin", Begin::new(From::Export(name), "", self.locale.clone()))), Open::Nothing);
                return;
            }
            StructureMsg::Away(who, cover) => {
                let days = Days::new(cover, (!who.is_empty()).then_some(&*who), &self.firm, today, self.locale.clone());
                (self.days, self.open) = (Some(Nested::new("days", days)), Open::Nothing);
                return;
            }
            StructureMsg::Leaves(who) => {
                (self.leaves, self.open) = (Some(Nested::new("leaves", Leaves::new(&who, "", &self.firm, today, self.locale.clone()))), Open::Nothing);
                return;
            }
            StructureMsg::Sees(who) => {
                (self.sees, self.open) = (Some(Nested::new("sees", Sees::new(&who, self.locale.clone()))), Open::Nothing);
                return;
            }
            StructureMsg::Org(message) => self.org.update(message, cx, StructureMsg::Org),
            StructureMsg::People(message) => self.people.update(message, cx, StructureMsg::People),
            StructureMsg::Absences(message) => self.absences.update(message, cx, StructureMsg::Absences),
            StructureMsg::Plans(message) => self.plans.update(message, cx, StructureMsg::Plans),
            StructureMsg::Roles(message) => self.roles.update(message, cx, StructureMsg::Roles),
            StructureMsg::Plan(message) => match &mut self.plan {
                Some(plan) => plan.update(message, cx, StructureMsg::Plan),
                None => return,
            },
            StructureMsg::Edit(message) => match &mut self.edit {
                Some(edit) => edit.update(message, cx, StructureMsg::Edit),
                None => return,
            },
            StructureMsg::Days(message) => above!(days, message, StructureMsg::Days),
            StructureMsg::Leaving(message) => above!(leaves, message, StructureMsg::Leaving),
            StructureMsg::Seen(message) => above!(sees, message, StructureMsg::Seen),
            StructureMsg::Begin(message) => above!(begin, message, StructureMsg::Begin),
            StructureMsg::Toasts(message) => {
                if let Some(message) = self.toasts.update(message, cx, StructureMsg::Toasts) {
                    self.update(message, cx);
                }
                return;
            }
        };
        self.follow(told, cx);
        self.toasts.gather(cx, StructureMsg::Toasts);
    }
}
