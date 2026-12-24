// =============================================================================
// File: tentaflow-view/src/tests.rs
// Purpose: Forms, the wizard and nested controls, used the way a person does:
//          through what stands on the screen.
// =============================================================================

use std::rc::Rc;

use crate::data::{Can, Change, Choice, Facets, Field, FieldKind, Memory, Page, Query, Record, Reply, Right, Source, Ticket, Tone, Value};
use crate::form::{Form, FormMsg};
use crate::node::{Event, Node, On, Str};
use crate::paper::Desk;
use crate::run::{Control, Cx};
use crate::wizard::{Step, Wizard, WizardMsg};
use crate::Locale;

struct Sheet {
    form: Form,
    read: Option<Vec<(Str, Value)>>,
}

#[derive(Clone)]
enum SheetMsg {
    Form(FormMsg),
    Save,
}

impl Control for Sheet {
    type Msg = SheetMsg;

    fn view(&self) -> Node<SheetMsg> {
        self.form.view(None).map(SheetMsg::Form)
    }

    fn update(&mut self, message: SheetMsg, cx: &mut Cx<SheetMsg>) {
        match message {
            SheetMsg::Form(message) => cx.inside(SheetMsg::Form, |cx| self.form.update(message, cx)),
            SheetMsg::Save => self.read = self.form.read(None, cx),
        }
    }
}

fn locale() -> Locale {
    // The 24th of December 2026, 13:58, in a place two hours ahead.
    Locale::new("pl").clock(|_| 120).now(|| 1_798_113_480_000)
}

fn sheet(fields: Vec<Field>) -> Desk<Sheet> {
    Desk::new(Sheet { form: Form::new("form", fields.into(), locale()), read: None })
}

fn wards() -> FieldKind {
    let names = ["Anestezjologia", "Chirurgia", "Diagnostyka", "Endokrynologia", "Kardiologia", "Laboratorium", "Neurologia", "Onkologia", "Ortopedia"];
    FieldKind::Choice(names.iter().enumerate().map(|(at, name)| Choice::new(&at.to_string(), name, Tone::Plain)).collect())
}

fn number(range: (f64, f64)) -> Field {
    Field::new("n", "Ile", FieldKind::Number { decimals: 0, unit: "".into() }).range(range.0, range.1)
}

#[test]
fn what_is_typed_comes_out_as_a_value_of_its_kind() {
    let mut desk = sheet(vec![
        Field::new("name", "Nazwa", FieldKind::Text).required(),
        Field::new("size", "Limit", FieldKind::Bytes),
        Field::new("long", "Najdłużej", FieldKind::Length),
        Field::new("when", "Kiedy", FieldKind::Time { clock: true }),
        Field::new("tags", "Etykiety", FieldKind::Tags),
    ]);
    for (at, text) in ["Badania TK", "1,5 TB", "1 min 30 s", "2026-12-24 08:15"].into_iter().enumerate() {
        let field = desk.paper.having("tv-field__input")[at];
        desk.type_in(field, text);
    }
    let tags = desk.paper.having("tv-field__input")[4];
    desk.type_in(tags, "pilne,");
    let tags = desk.paper.having("tv-field__input")[4];
    // Typed and not closed; it counts too.
    desk.type_in(tags, "onkologia");
    desk.send(SheetMsg::Save);
    let read = desk.control.read.clone().expect("everything is right");
    let want = [
        Value::Text("Badania TK".into()),
        Value::Number(1.5e12),
        Value::Number(90_000.0),
        Value::Time(1_798_092_900_000),
        Value::Many(vec![Str::from("pilne"), Str::from("onkologia")].into()),
    ];
    assert_eq!(read.into_iter().map(|(_, value)| value).collect::<Vec<_>>(), want);
}

#[test]
fn a_wrong_field_says_why_and_gets_the_keyboard() {
    let mut desk = sheet(vec![Field::new("name", "Nazwa", FieldKind::Text).required(), number((1.0, 65_535.0))]);
    let port = desk.paper.having("tv-field__input")[1];
    desk.type_in(port, "99000");
    desk.send(SheetMsg::Save);
    assert!(desk.control.read.is_none());
    let hints: Vec<_> = desk.paper.having("tv-hint").into_iter().map(|id| desk.paper.words(id)).collect();
    assert_eq!(hints, ["To pole musi być wypełnione", "Dozwolone od 1 do 65 535"]);
    assert_eq!(desk.keyboard, Some("form-name".into()));
    // Typing takes the complaint away.
    let port = desk.paper.having("tv-field__input")[1];
    desk.type_in(port, "5432");
    assert_eq!(desk.paper.having("tv-hint").len(), 1);
}

#[test]
fn a_number_is_stepped_inside_its_range() {
    let mut desk = sheet(vec![number((0.0, 10.0))]);
    let more = desk.paper.having("tv-field__do")[1];
    desk.press(more);
    assert_eq!(desk.paper.attr(desk.paper.having("tv-field__input")[0], "value"), "0");
    for _ in 0..12 {
        let more = desk.paper.having("tv-field__do")[1];
        desk.press(more);
    }
    assert_eq!(desk.paper.attr(desk.paper.having("tv-field__input")[0], "value"), "10");
}

#[test]
fn a_long_list_is_searched_and_enter_takes_the_first() {
    let mut desk = sheet(vec![Field::new("ward", "Oddział", wards()).required()]);
    let list = desk.paper.having("tv-select")[0];
    desk.press(list);
    assert_eq!(desk.paper.having("tv-item").len(), 9);
    // Letters without their marks find too.
    let search = desk.paper.having("tv-field__input")[0];
    desk.type_in(search, "ONKO");
    assert_eq!(desk.paper.having("tv-item").len(), 1);
    let search = desk.paper.having("tv-field__input")[0];
    assert!(desk.event(search, On::Key, Event { text: "Enter".into(), ..Event::default() }));
    assert!(desk.paper.having("tv-pop").is_empty());
    assert_eq!(desk.paper.words(desk.paper.having("tv-select")[0]), "Onkologia");
}

#[test]
fn a_day_of_the_calendar_keeps_the_hour() {
    let mut desk = sheet(vec![Field::new("when", "Kiedy", FieldKind::Time { clock: true })]);
    let field = desk.paper.having("tv-field__input")[0];
    desk.type_in(field, "2026-12-24 08:15");
    desk.press(desk.paper.having("tv-field__do")[0]);
    let days = desk.paper.having("tv-day");
    assert_eq!(days.len(), 42);
    let tenth = days.into_iter().find(|id| desk.paper.words(*id) == "10" && !desk.paper.has(*id, "is-out")).expect("the tenth");
    desk.press(tenth);
    assert_eq!(desk.paper.attr(desk.paper.having("tv-field__input")[0], "value"), "2026-12-10 08:15");
}

#[test]
fn a_right_goes_back_to_what_comes_from_above() {
    let mut desk = Desk::new(Sheet {
        form: Form::new("form", vec![Field::new("see", "Widzi", FieldKind::Right(Right::Has))].into(), locale()).with("see", Value::Inherited { value: Rc::new(Value::Text("allow".into())), from: "Lekarze".into() }),
        read: None,
    });
    assert_eq!(desk.paper.words(desk.paper.having("tv-select")[0]), "ma (z: Lekarze)");
    desk.press(desk.paper.having("tv-select")[0]);
    desk.press(desk.paper.having("tv-item")[1]);
    assert_eq!(desk.paper.words(desk.paper.having("tv-select")[0]), "nie ma");
    desk.press(desk.paper.having("tv-select")[0]);
    let last = desk.paper.having("tv-item").len() - 1;
    desk.press(desk.paper.having("tv-item")[last]);
    desk.send(SheetMsg::Save);
    assert_eq!(desk.control.read.as_deref(), Some(&[("see".into(), Value::Missing)][..]));
}

#[test]
fn the_form_says_what_is_said_less_often() {
    let field = |name: &str| Field::new(name, name, FieldKind::Text);
    let mostly_free = sheet(vec![field("a").required(), field("b"), field("c")]);
    let says = |desk: &Desk<Sheet>| desk.paper.having("tv-label__may").into_iter().map(|id| desk.paper.words(id)).collect::<Vec<_>>();
    assert_eq!(says(&mostly_free), ["wymagane"]);
    assert_eq!(says(&sheet(vec![field("a").required(), field("b").required(), field("c")])), ["można pominąć"]);
}

/// Refuses the first change, takes the second.
struct Strict {
    inner: Memory,
    asked: std::cell::Cell<u32>,
}

impl Source for Strict {
    fn fields(&self) -> Rc<[Field]> {
        self.inner.fields()
    }
    fn can(&self) -> Can {
        self.inner.can()
    }
    fn load(&self, query: &Query, ticket: Ticket) -> Reply<Page> {
        self.inner.load(query, ticket)
    }
    fn facets(&self, field: &str, query: &Query, ticket: Ticket) -> Reply<Option<Facets>> {
        self.inner.facets(field, query, ticket)
    }
    fn apply(&self, change: &Change, ticket: Ticket) -> Reply<Result<Vec<Rc<Record>>, Str>> {
        self.asked.set(self.asked.get() + 1);
        if self.asked.get() == 1 {
            return Reply::Now(Err("Serwer nie odpowiada".into()));
        }
        self.inner.apply(change, ticket)
    }
}

fn wizard() -> Desk<Wizard> {
    let inner = Memory::new(vec![Field::new("name", "Nazwa", FieldKind::Text).required(), Field::new("ward", "Oddział", wards()).required()]);
    let steps = vec![Step::new("Nazwa", "Jak się nazywa?", &["name"]), Step::new("Oddział", "Czyje to jest?", &["ward"]), Step::new("Sprawdź", "Sprawdź", &[])];
    Desk::new(Wizard::new(Rc::new(Strict { inner, asked: Default::default() }), "Nowe", "Utwórz", steps, locale()))
}

impl Desk<Wizard> {
    fn title(&self) -> String {
        self.paper.words(self.paper.having("tv-wizard__title")[0])
    }
}

#[test]
fn a_wizard_goes_on_only_with_what_it_asked_for() {
    let mut desk = wizard();
    desk.send(WizardMsg::Next);
    assert_eq!(desk.title(), "Jak się nazywa?");
    assert_eq!(desk.paper.having("is-wrong").len(), 2, "the field and what is under it");
    let name = desk.paper.having("tv-field__input")[0];
    desk.type_in(name, "Laboratorium");
    desk.send(WizardMsg::Next);
    assert_eq!(desk.title(), "Czyje to jest?");
    // Steps ahead cannot be pressed, the ones behind can.
    desk.press(desk.paper.having("tv-step")[0]);
    assert_eq!(desk.title(), "Jak się nazywa?");
    assert_eq!(desk.paper.attr(desk.paper.having("tv-field__input")[0], "value"), "Laboratorium");
}

#[test]
fn the_last_step_shows_everything_and_a_refusal_loses_nothing() {
    let mut desk = wizard();
    let name = desk.paper.having("tv-field__input")[0];
    desk.type_in(name, "Laboratorium");
    desk.send(WizardMsg::Next);
    desk.press(desk.paper.having("tv-select")[0]);
    desk.press(desk.paper.having("tv-item")[5]);
    desk.send(WizardMsg::Next);
    let pairs: Vec<_> = desk.paper.having("tv-pair").into_iter().map(|id| desk.paper.words(id)).collect();
    assert_eq!(pairs, ["Nazwa Laboratorium", "Oddział Laboratorium"]);
    desk.send(WizardMsg::Next);
    assert_eq!(desk.paper.words(desk.paper.having("tv-notice")[0]), "Serwer nie odpowiada");
    assert!(!desk.control.is_over());
    desk.send(WizardMsg::Next);
    assert!(desk.control.is_over());
    assert!(desk.told.contains(&"done"));
}

#[test]
fn two_controls_of_one_kind_keep_their_names_apart() {
    let node: Node<FormMsg> = Form::new("form", vec![Field::new("ward", "Oddział", wards())].into(), locale()).view(None).named("left");
    fn keys(node: &Node<FormMsg>, found: &mut Vec<String>) {
        found.extend(node.key.iter().map(|key| format!("{key:?}")));
        node.children.iter().for_each(|child| keys(child, found));
    }
    let mut found = Vec::new();
    keys(&node, &mut found);
    assert!(!found.is_empty() && found.iter().all(|key| key.contains("left/form-")), "{found:?}");
}
