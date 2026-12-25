// =============================================================================
// File: tentaflow-view-web/src/drafts/structure/away.rs
// Purpose: Who is away and when, who stands in for them, who is leaving; and
//          the window that writes such days down for anybody.
// =============================================================================

use std::rc::Rc;

use tentaflow_view::calendar::{Calendar, CalendarMsg, View};
use tentaflow_view::data::{Choice, Field, FieldKind, Id, Memory, Tone, Value};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::node::{boxed, text};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::people::{People, PeopleMsg};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::Window;
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Str};

use super::data::{Firm, AWAY, KINDS};
use super::{everybody, one_of};

#[derive(Clone, Debug)]
pub enum AbsencesMsg {
    Calendar(CalendarMsg),
    Person(&'static str),
    Leaves(&'static str),
}

pub struct Absences {
    locale: Locale,
    today: i64,
    calendar: Nested<Calendar>,
}

fn kind_of(id: &str) -> &'static str {
    KINDS.iter().find(|(own, ..)| *own == id).map_or("", |(_, name, _)| name)
}

impl Absences {
    pub fn new(today: i64, locale: Locale) -> Absences {
        let mut memory = Memory::new(vec![
            Field::new("who", "Osoba", FieldKind::Text),
            Field::new("from", "Od dnia", FieldKind::Time { clock: true }),
            Field::new("to", "Do dnia", FieldKind::Time { clock: true }),
            Field::new("kind", "Rodzaj", FieldKind::Choice(KINDS.map(|(id, name, tone)| Choice::new(id, name, tone)).into())),
            Field::new("deputy", "Zastępuje", FieldKind::Person),
        ])
        .read_only();
        for (at, (who, first, last, kind, deputy)) in AWAY.into_iter().enumerate() {
            memory.push(Id::Number(at as u64), vec![
                Value::Text(who.into()),
                Value::Time(locale.midnight(today + first)),
                Value::Time(locale.midnight(today + last + 1)),
                Value::Text(kind.into()),
                if deputy.is_empty() { Value::Missing } else { Value::Text(deputy.into()) },
            ]);
        }
        let calendar = Calendar::new(Rc::new(memory), locale.clone(), "Nieobecności", "who", "from", "to").kind("kind").facts(&["kind", "deputy"]).views(&[View::Month, View::List]);
        Absences { calendar: Nested::new("calendar", calendar), locale, today }
    }
}

impl Control for Absences {
    type Msg = AbsencesMsg;

    fn view(&self) -> Node<AbsencesMsg> {
        let l = &self.locale;
        let now = AWAY.iter().filter(|(_, first, last, ..)| *first <= 0 && *last >= 0).map(|(who, _, last, kind, deputy)| {
            let line = Thing::new(*who, parts::sized(parts::face(who), 30), *who, format!("{} do {}", kind_of(kind), l.short_day(self.today + last))).opens(AbsencesMsg::Person(who));
            line.state(if deputy.is_empty() { parts::state(Tone::Warn, "bez zastępcy".into()) } else { parts::state(Tone::Good, format!("zastępuje {deputy}").into()) })
        });
        let always = [("Marek Nowak", "Anna Kowalska", "wszystko"), ("Stefan Kruk", "Dorota Jarząb", "wszystko"), ("Ewa Lis", "Anna Kowalska", "tylko zatwierdzenia")];
        let always = always.map(|(deputy, who, what)| Thing::new(format!("{deputy}{what}"), parts::sized(parts::face(deputy), 30), deputy, format!("za: {who}, {what}")).opens(AbsencesMsg::Person(deputy)));
        let leaves = Thing::new("Marek Nowak", parts::sized(parts::face("Robert Czajka"), 30), "Robert Czajka", format!("ostatni dzień: {}", l.short_day(self.today + 36))).state(parts::state(Tone::Warn, "2 sprawy bez nowej osoby".into())).opens(AbsencesMsg::Leaves("Robert Czajka"));
        parts::split(
            false,
            self.calendar.view(AbsencesMsg::Calendar),
            parts::stack([
                parts::card("Dziś nie ma".into(), None).child(things("Dziś nie ma", now)),
                parts::card("Zastępują na stałe".into(), None).child(things("Zastępują na stałe", always)),
                parts::card("Odchodzą".into(), None).child(things("Odchodzą", [leaves])),
            ]),
        )
    }

    fn update(&mut self, message: AbsencesMsg, cx: &mut Cx<AbsencesMsg>) {
        match message {
            AbsencesMsg::Calendar(message) => drop(self.calendar.update(message, cx, AbsencesMsg::Calendar)),
            AbsencesMsg::Person(who) => cx.emit("person", vec![("who".into(), Value::Text(who.into()))]),
            AbsencesMsg::Leaves(who) => cx.emit("leaves", vec![("who".into(), Value::Text(who.into()))]),
        }
    }
}

// ---- the window ----------------------------------------------------------------------

#[derive(Clone, Debug)]
pub enum DaysMsg {
    Who(PeopleMsg),
    Deputy(PeopleMsg),
    Form(FormMsg),
    Close,
    Save,
}

/// Days somebody is away, or days somebody stands in for them.
pub struct Days {
    locale: Locale,
    cover: bool,
    who: Nested<People>,
    deputy: Nested<People>,
    form: Form,
}

const SCOPES: [&str; 3] = ["Wszystko", "Tylko zatwierdzenia", "Tylko sprawy, które przeszły wyżej"];

impl Days {
    pub fn new(cover: bool, who: Option<&str>, firm: &Firm, today: i64, locale: Locale) -> Days {
        let day = |id: &str, label: &str| Field::new(id, label, FieldKind::Time { clock: false });
        let mut fields = vec![day("first", "Od dnia").required().short(), day("last", "Ostatni dzień").about("Puste: do odwołania.").short()];
        if !cover {
            fields.insert(0, Field::new("kind", "Rodzaj", FieldKind::Choice(KINDS.map(|(id, name, _)| Choice::new(id, name, Tone::Plain)).into())).required());
        }
        fields.push(Field::new("scope", "W czym zastępuje", one_of(SCOPES)).required());
        let all = everybody(firm, &locale, today);
        let form = Form::new("days", fields.into(), locale.clone()).with("kind", Value::Text("leave".into())).with("first", Value::Time(locale.midnight(today))).with("scope", Value::Text(SCOPES[0].into()));
        let chosen: Vec<&str> = who.into_iter().collect();
        Days { who: Nested::new("who", People::new("Kogo dotyczy", all.clone(), locale.clone()).with(&chosen)), deputy: Nested::new("deputy", People::new("Kto zastępuje", all, locale.clone())), cover, form, locale }
    }
}

impl Control for Days {
    type Msg = DaysMsg;

    fn view(&self) -> Node<DaysMsg> {
        let who = parts::labelled(if self.cover { "Za kogo" } else { "Kogo nie będzie" }, "", self.who.view(DaysMsg::Who));
        let none = self.deputy.chosen().is_empty();
        let deputy = parts::labelled("Kto zastępuje", if none && !self.cover { "Bez zastępcy sprawy idą poziom wyżej." } else { "" }, self.deputy.view(DaysMsg::Deputy));
        let fields: Vec<Str> = ["kind", "first", "last"].into_iter().chain((!none || self.cover).then_some("scope")).map(Str::from).collect();
        let form = |ids: &[Str]| self.form.view(Some(ids)).map(DaysMsg::Form);
        Window::new("days", if self.cover { "Nowe zastępstwo" } else { "Nowa nieobecność" })
            .icon(if self.cover { "users" } else { "calendar" })
            .child(boxed("tv-form").child(who))
            .child(form(&fields[..3]))
            .child(boxed("tv-form").child(deputy))
            .maybe((fields.len() > 3).then(|| form(&fields[3..])))
            .child(text("tv-hint", "Daty widzi ta osoba, jej przełożeni i administrator. Pozostali widzą tylko, że jej nie ma."))
            .foot([Button::new("Anuluj").weight(Weight::Quiet).sends(DaysMsg::Close), Button::new("Dodaj").weight(Weight::Main).off(self.who.chosen().is_empty() || (self.cover && none)).sends(DaysMsg::Save)])
            .keeps(self.form.touched())
            .node(&self.locale, DaysMsg::Close)
    }

    fn update(&mut self, message: DaysMsg, cx: &mut Cx<DaysMsg>) {
        match message {
            DaysMsg::Who(message) => drop(self.who.update(message, cx, DaysMsg::Who)),
            DaysMsg::Deputy(message) => drop(self.deputy.update(message, cx, DaysMsg::Deputy)),
            DaysMsg::Form(message) => cx.inside(DaysMsg::Form, |cx| self.form.update(message, cx)),
            DaysMsg::Close => cx.emit("close", Vec::new()),
            DaysMsg::Save => {
                if self.form.read(None, cx).is_some() {
                    let name = self.who.chosen().first().map_or("".into(), |who| who.name.clone());
                    let says = format!("{}: {name}", if self.cover { "Dodano zastępstwo" } else { "Dodano nieobecność" });
                    cx.emit("done", vec![("says".into(), Value::Text(says.into()))]);
                }
            }
        }
    }
}
