// =============================================================================
// File: tentaflow-view-web/src/drafts/structure/plans.rs
// Purpose: What will change and when, what changed and who did it; and one plan
//          with the chart it leads to, approved here or sent back.
// =============================================================================

use std::rc::Rc;

use tentaflow_view::data::{Choice, Field, FieldKind, Id, Memory, Tone, Value};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::frame::Family;
use tentaflow_view::grid::{self, Column, Grid, Look, Options, Role, View};
use tentaflow_view::head::{page, trail, Head};
use tentaflow_view::node::{boxed, text};
use tentaflow_view::org::{Org, OrgMsg};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::{Size, Window};
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Str};

use super::super::picked;
use super::data::Firm;

/// One change: a picture, what happened, and what was there before.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub glyph: &'static str,
    pub what: Str,
    pub was: Str,
}

impl Change {
    pub fn new(glyph: &'static str, what: impl Into<Str>, was: impl Into<Str>) -> Change {
        Change { glyph, what: what.into(), was: was.into() }
    }
}

/// What `Firm::planned` changes.
pub fn planned() -> Vec<Change> {
    vec![
        Change::new("users", "Nowa jednostka: Zespół Badań Klinicznych", "Pion medyczny"),
        Change::new("person", "Olga Mazur: kierownik zespołu", "Było: koordynator badań, Zakład Radiologii"),
        Change::new("plus", "Nowe stanowisko: Koordynator badań", "Zespół Badań Klinicznych, na razie wakat"),
        Change::new("person", "Natalia Żuk: kierownik działu", "Zakupy, było: wakat"),
    ]
}

pub fn changes<M: Clone + 'static>(all: &[Change], out: Option<fn(usize) -> M>) -> Node<M> {
    things("Zmiany", all.iter().enumerate().map(|(at, one)| {
        let line = Thing::new(one.what.clone(), parts::tile(one.glyph, Tone::Accent, ""), one.what.clone(), one.was.clone());
        match out {
            Some(out) => line.does([Button::new("Cofnij tę zmianę").icon("undo").bare().small().weight(Weight::Quiet).sends(out(at))]),
            None => line,
        }
    }))
}

/// When, what, whose, how it was made.
const PAST: [(i64, &str, &str, &str); 9] = [
    (3, "Weronika Pająk: lekarz opisujący", "Halina Wrzos", "now"),
    (12, "Nowe stanowisko: Technik, Pracownia TK", "Tomasz Zieliński", "now"),
    (18, "Zakupy: odszedł kierownik, zostaje wakat", "Halina Wrzos", "plan"),
    (41, "52 osoby z pliku kadry-listopad.xlsx", "Tomasz Lis", "file"),
    (56, "Paweł Sroka: technik, było: praktykant", "Anna Kowalska", "now"),
    (85, "Osobna Pracownia MR: 1 jednostka, 3 osoby", "Halina Wrzos", "plan"),
    (120, "Marek Nowak zastępuje Annę Kowalską na stałe", "Tomasz Zieliński", "now"),
    (201, "Nowa nazwa: Zakład Radiologii, było: Pracownia RTG", "Halina Wrzos", "now"),
    (299, "Pierwszy zapis: 14 jednostek, 45 osób", "Tomasz Lis", "file"),
];

#[derive(Clone, Debug)]
pub enum PlansMsg {
    Open,
    Past(grid::Msg),
    Close,
}

pub struct Plans {
    locale: Locale,
    past: Nested<Grid>,
    one: Option<usize>,
}

impl Plans {
    pub fn new(now: i64, state: &str, locale: Locale) -> Plans {
        let ways = [Choice::new("now", "od razu", Tone::Plain), Choice::new("plan", "z planu", Tone::Accent), Choice::new("file", "z pliku", Tone::Info)];
        let mut memory = Memory::new(vec![Field::new("what", "Co się zmieniło", FieldKind::Text), Field::new("who", "Kto", FieldKind::Person), Field::new("how", "Jak", FieldKind::Choice(ways.into())), Field::new("at", "Kiedy", FieldKind::Time { clock: true })]).read_only();
        for (at, (days, what, who, how)) in PAST.into_iter().enumerate() {
            memory.push(Id::Number(at as u64), vec![Value::Text(what.into()), Value::Text(who.into()), Value::Text(how.into()), Value::Time(now - days * super::super::DAY - at as i64 * 47 * 60_000)]);
        }
        let columns = vec![Column::new("what", 380.0).grow(2.0).role(Role::Title), Column::new("who", 190.0).grow(0.6).role(Role::Note), Column::new("how", 120.0).look(Look::Auto).role(Role::State), Column::new("at", 130.0).look(Look::Moment)];
        let options = Options { label: "Historia zmian".into(), on_phone: Some(View::List), search: true, sort: true, filter: true, noun: Some("zmiana|zmiany|zmian".into()), ..Options::default() };
        Plans { past: Nested::new("past", Grid::new(Rc::new(memory), columns, options, locale.clone())), one: state.split(',').any(|word| word == "past").then_some(5), locale }
    }
}

impl Control for Plans {
    type Msg = PlansMsg;

    fn view(&self) -> Node<PlansMsg> {
        let plans = [
            Thing::new("clinic", parts::tile("calendar", Tone::Accent, ""), "Zespół Badań Klinicznych", "Od 1 stycznia 2027 · 4 zmiany · Halina Wrzos").state(parts::state(Tone::Warn, "czeka na zatwierdzenie".into())).opens(PlansMsg::Open),
            Thing::new("draft", parts::tile("edit", Tone::Plain, ""), "Zakupy razem z magazynem", "Bez daty · 2 zmiany · Twój szkic").state(parts::state(Tone::Plain, "szkic".into())).opens(PlansMsg::Open),
        ];
        let window = self.one.map(|at| {
            let (_, what, who, _) = PAST[at];
            let made = [Change::new("flask", "Nowa jednostka: Pracownia MR", "Zakład Radiologii"), Change::new("person", "Karol Bednarz: kierownik pracowni", "Było: starszy technik, Zakład Radiologii"), Change::new("person", "Iga Wolska: technik", "Było: Zakład Radiologii"), Change::new("person", "Michał Rudzki: technik", "Było: Zakład Radiologii")];
            Window::new("past", what)
                .icon("history")
                .child(parts::facts([("Kto".into(), text("", who)), ("Zatwierdził".into(), text("", "Adam Górski")), ("Od kiedy".into(), text("", "1 października 2026"))]))
                .child(changes(&made, None))
                .foot([Button::new("Zamknij").weight(Weight::Quiet).sends(PlansMsg::Close)])
                .node(&self.locale, PlansMsg::Close)
        });
        parts::stack([parts::card("Plany".into(), None).child(things("Plany", plans)), self.past.view(PlansMsg::Past)]).maybe(window)
    }

    fn update(&mut self, message: PlansMsg, cx: &mut Cx<PlansMsg>) {
        match message {
            PlansMsg::Open => cx.emit("plan", Vec::new()),
            PlansMsg::Past(message) => {
                for (name, data) in self.past.update(message, cx, PlansMsg::Past) {
                    if name == "open" {
                        self.one = data.first().and_then(|(_, value)| value.text()?.parse().ok());
                    }
                }
            }
            PlansMsg::Close => self.one = None,
        }
    }
}

// ---- one plan ------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub enum PlanMsg {
    Org(OrgMsg),
    Back,
    Refuse(bool),
    Why(FormMsg),
    Refused,
    Approve,
}

/// A plan somebody else made: the chart as it will be, beside what changes.
pub struct Plan {
    locale: Locale,
    org: Nested<Org>,
    persons: bool,
    today: i64,
    refuses: bool,
    why: Form,
}

impl Plan {
    pub fn new(state: &str, today: i64, locale: Locale) -> Plan {
        let why = Form::new("why", vec![Field::new("why", "Co poprawić", FieldKind::Long).required().about("Zobaczy to autor planu.")].into(), locale.clone());
        let mut plan = Plan { org: Nested::new("org", Org::new(locale.clone(), "")), persons: false, today, refuses: state.split(',').any(|word| word == "reject"), why, locale };
        plan.lays();
        plan
    }

    fn lays(&mut self) {
        let org = Org::new(self.locale.clone(), "Struktura od 1 stycznia 2027").turns(&super::TURNS, usize::from(self.persons));
        self.org = Nested::new("org", org.with(&super::chart(&Firm::planned(), self.persons, &self.locale, self.today)));
    }
}

impl Control for Plan {
    type Msg = PlanMsg;

    fn view(&self) -> Node<PlanMsg> {
        let head = Head::new("Zespół Badań Klinicznych")
            .icon("calendar", Family::Work)
            .trail(trail("Droga", &[("Struktura organizacyjna".into(), PlanMsg::Back)], "Plan zmian".into()))
            .state(parts::state(Tone::Warn, "czeka na zatwierdzenie".into()))
            .does([Button::new("Odrzuć").weight(Weight::Quiet).sends(PlanMsg::Refuse(true)), Button::new("Zatwierdź").icon("check").weight(Weight::Main).sends(PlanMsg::Approve)])
            .tall();
        let facts = parts::facts([
            ("Od kiedy".into(), text("", "1 stycznia 2027")),
            ("Kto przygotował".into(), text("", "Halina Wrzos")),
            ("Dlaczego".into(), text("", "Dwa nowe badania ruszają w styczniu i potrzebują osobnego zespołu.")),
        ]);
        let refuses = self.refuses.then(|| {
            Window::new("refuse", "Odrzucić ten plan?")
                .icon("x")
                .size(Size::Small)
                .child(self.why.view(None).map(PlanMsg::Why))
                .foot([Button::new("Anuluj").weight(Weight::Quiet).sends(PlanMsg::Refuse(false)), Button::new("Odrzuć plan").weight(Weight::Final).sends(PlanMsg::Refused)])
                .keeps(self.why.touched())
                .node(&self.locale, PlanMsg::Refuse(false))
        });
        let body = parts::split(
            false,
            self.org.view(PlanMsg::Org),
            parts::stack([
                parts::card("O planie".into(), None).child(facts),
                parts::card("Co się zmieni".into(), Some(parts::count("4", Tone::Plain))).child(changes(&planned(), None)),
                parts::note(Tone::Warn, "Po tej zmianie: 1 wakat".into(), "Koordynator badań w nowym zespole. Sprawy pójdą na razie do Olgi Mazur.".into(), None),
            ]),
        );
        boxed("").child(page(head, [body])).maybe(refuses)
    }

    fn update(&mut self, message: PlanMsg, cx: &mut Cx<PlanMsg>) {
        match message {
            PlanMsg::Org(message) => {
                for (name, data) in self.org.update(message, cx, PlanMsg::Org) {
                    if name == "turn" {
                        self.persons = data.first().is_some_and(|(_, id)| id.text() == Some("people"));
                        self.lays();
                    }
                }
            }
            PlanMsg::Back => cx.emit("back", Vec::new()),
            PlanMsg::Refuse(refuses) => self.refuses = refuses,
            PlanMsg::Why(message) => cx.inside(PlanMsg::Why, |cx| self.why.update(message, cx)),
            PlanMsg::Refused => {
                if self.why.read(None, cx).is_some() && picked(&self.why, "why").is_some() {
                    cx.emit("saved", vec![("says".into(), Value::Text("Plan odrzucony, wraca do autora".into()))]);
                }
            }
            PlanMsg::Approve => cx.emit("saved", vec![("says".into(), Value::Text("Zatwierdzono. Zmiany wejdą w życie 1 stycznia 2027".into()))]),
        }
    }
}
