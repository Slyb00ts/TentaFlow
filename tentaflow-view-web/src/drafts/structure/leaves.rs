// =============================================================================
// File: tentaflow-view-web/src/drafts/structure/leaves.rs
// Purpose: Somebody leaves the hospital: the last day, and who takes over each
//          thing they hold. What could not be given is tried again from here.
// =============================================================================

use tentaflow_view::data::{Field, FieldKind, Tone, Value};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::node::{boxed, text};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::people::{People, PeopleMsg};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::{Size, Window};
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Str};

use super::super::picked;
use super::data::Firm;
use super::{everybody, one_of};

/// What they hold: name, where it is, and who is the most likely to take it.
const HOLDS: [(&str, &str, &str); 5] = [
    ("Zastępca kierownika", "Stanowisko w Pracowni TK", "Ewa Lis"),
    ("Badania przesiewowe", "Projekt, 4 zadania w toku", "Olga Mazur"),
    ("Pracownia TK", "Projekt, prowadzi go", "Anna Kowalska"),
    ("Próby aparatu po przeglądzie", "3 przypadki testowe", "Paweł Sroka"),
    ("Zastępstwo za Annę Kowalską", "29 grudnia do 6 stycznia", "Ewa Lis"),
];
const VACANT: &str = "Zostaje wakat";

#[derive(Clone, Debug)]
pub enum LeavesMsg {
    All(PeopleMsg),
    Form(FormMsg),
    Plan,
    Again,
    Close,
}

pub struct Leaves {
    locale: Locale,
    who: Str,
    last: i64,
    all: Nested<People>,
    form: Form,
    /// Everything was given, but not all of it was taken.
    result: bool,
}

impl Leaves {
    pub fn new(who: &str, state: &str, firm: &Firm, today: i64, locale: Locale) -> Leaves {
        let result = state.split(',').any(|word| word == "result");
        let takers: Vec<Str> = everybody(firm, &locale, today).into_iter().map(|one| one.name).filter(|name| **name != *who).collect();
        let fields = [Field::new("last", "Ostatni dzień pracy", FieldKind::Time { clock: false }).required()]
            .into_iter()
            .chain(HOLDS.iter().enumerate().map(|(at, (name, about, _))| {
                let first = (at == 0).then(|| Str::from(VACANT));
                Field::new(name, name, one_of(first.into_iter().chain(takers.iter().cloned()))).required().about(about).short()
            }))
            .chain([Field::new("note", "Notatka dla tych, którzy przejmują", FieldKind::Long).hint("Co jest zrobione, co zostało, gdzie szukać")]);
        let form = Form::new("leaves", fields.collect(), locale.clone()).with("last", Value::Time(locale.midnight(today + 37)));
        let form = HOLDS.iter().fold(form, |form, (name, _, taker)| form.with(name, Value::Text((*taker).into())));
        let people = everybody(firm, &locale, today).into_iter().filter(|one| *one.name != *who).collect();
        Leaves { all: Nested::new("all", People::new("Wszystko dla jednej osoby", people, locale.clone())), who: who.into(), last: today + 37, form, result, locale }
    }

    fn after(&self) -> Node<LeavesMsg> {
        let lines = HOLDS.iter().enumerate().map(|(at, (name, about, taker))| {
            let line = Thing::new(*name, parts::sized(parts::face(taker), 30), *name, format!("{about} · {taker}"));
            if at == 3 { line.state(parts::state(Tone::Bad, "nie udało się".into())) } else { line.state(parts::state(Tone::Good, "przekazano".into())) }
        });
        Window::new("leaves", format!("Odejście: {}", self.who))
            .icon("logout")
            .child(parts::note(Tone::Warn, "Jednej rzeczy nie udało się przekazać".into(), "Paweł Sroka nie należy do projektu „Próby aparatu”. Dodaj tę osobę do projektu albo wybierz inną.".into(), None))
            .child(things("Co przekazano", lines))
            .foot([Button::new("Zamknij").weight(Weight::Quiet).sends(LeavesMsg::Close), Button::new("Wybierz inną osobę").weight(Weight::Main).sends(LeavesMsg::Again)])
            .node(&self.locale, LeavesMsg::Close)
    }
}

impl Control for Leaves {
    type Msg = LeavesMsg;

    fn view(&self) -> Node<LeavesMsg> {
        if self.result {
            return self.after();
        }
        let ids = |names: &[&str]| names.iter().map(|name| Str::from(*name)).collect::<Vec<_>>();
        let form = |names: &[&str]| self.form.view(Some(&ids(names))).map(LeavesMsg::Form);
        let holds = HOLDS.map(|(name, ..)| name);
        let vacant = picked(&self.form, holds[0]).is_some_and(|taker| *taker == *VACANT);
        Window::new("leaves", format!("Odejście ze szpitala: {}", self.who))
            .icon("logout")
            .size(Size::Wide)
            .child(parts::beside(260, [form(&["last"]), boxed("tv-form").child(parts::labelled("Wszystko dla jednej osoby", "", self.all.view(LeavesMsg::All)))]))
            .child(parts::part("Kto co przejmie", "", form(&holds)))
            .maybe(vacant.then(|| text("tv-hint", "Dopóki stanowisko jest puste, sprawy idą poziom wyżej.")))
            .child(form(&["note"]))
            .child(text("tv-hint", format!("Do {} nic się nie zmienia. Potem konto zostaje wyłączone, a dostęp do 3 innych projektów wygasa.", self.locale.short_day(self.last))))
            .foot([Button::new("Anuluj").weight(Weight::Quiet).sends(LeavesMsg::Close), Button::new("Zaplanuj odejście").weight(Weight::Main).sends(LeavesMsg::Plan)])
            .keeps(self.form.touched())
            .node(&self.locale, LeavesMsg::Close)
    }

    fn update(&mut self, message: LeavesMsg, cx: &mut Cx<LeavesMsg>) {
        match message {
            LeavesMsg::All(message) => {
                let told = self.all.update(message, cx, LeavesMsg::All);
                if told.iter().any(|(name, _)| *name == "chosen") {
                    if let Some(who) = self.all.chosen().first().map(|who| who.name.clone()) {
                        let form = std::mem::replace(&mut self.form, Form::new("leaves", Vec::new().into(), self.locale.clone()));
                        self.form = HOLDS.iter().fold(form, |form, (name, ..)| form.with(name, Value::Text(who.clone())));
                    }
                }
            }
            LeavesMsg::Form(message) => cx.inside(LeavesMsg::Form, |cx| self.form.update(message, cx)),
            LeavesMsg::Plan => {
                if self.form.read(None, cx).is_some() {
                    cx.emit("done", vec![("says".into(), Value::Text(format!("Odejście zaplanowane: {}", self.who).into()))]);
                }
            }
            LeavesMsg::Again => self.result = false,
            LeavesMsg::Close => cx.emit("close", Vec::new()),
        }
    }
}
