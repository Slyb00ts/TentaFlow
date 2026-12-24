// =============================================================================
// File: tentaflow-view-web/src/agenda.rs
// Purpose: The calendar of the catalogue: a week of a team, made up around the
//          present day.
// =============================================================================

use std::cell::RefCell;
use std::rc::Rc;

use tentaflow_view::calendar::{Calendar, CalendarMsg};
use tentaflow_view::data::{Choice, Field, FieldKind, Id, Memory, Tone, Value};
use tentaflow_view::node::{boxed, text, Node, Place};
use tentaflow_view::parts;
use tentaflow_view::{Cx, Locale, Nested, Say};

use crate::boards::{Far, Line, ANSWER_MS};

pub struct Agenda {
    calendar: Nested<Calendar>,
    line: Line,
}

/// Monday of this week is 0: day, beginning and end in minutes, what, kind, where, who.
type Row = (i64, i64, i64, &'static str, &'static str, &'static str, &'static str);
const ROWS: [Row; 21] = [
    (0, 540, 585, "Odprawa zespołu", "meet", "Sala 2", "Anna Kowalska"),
    (0, 600, 690, "Przegląd zgłoszeń", "work", "", "Marek Nowak"),
    (1, 600, 690, "Przegląd dawek", "work", "Radiologia", "Ewa Wiśniewska"),
    (1, 630, 720, "Rozmowa z serwisem aparatu", "meet", "telefon", "Paweł Zieliński"),
    (1, 780, 840, "Szkolenie stażystów", "teach", "Sala 1", "Joanna Lis"),
    (2, 570, 630, "Kopia zapasowa", "tech", "serwer-1", "Paweł Zieliński"),
    (2, 720, 810, "Szkolenie z zapytań", "teach", "12 osób", "Marek Nowak"),
    (3, 540, 555, "Odprawa", "meet", "Sala 2", "Anna Kowalska"),
    (3, 600, 720, "Opis zbioru onkologia", "work", "z Joanną Lis", "Anna Kowalska"),
    (3, 630, 690, "Konsultacja z rejestrem nowotworów", "meet", "wideo", "Ewa Wiśniewska"),
    (3, 660, 750, "Nowe łącze do pracowni", "tech", "serwerownia", "Paweł Zieliński"),
    (3, 840, 900, "Raport miesięczny", "work", "", "Marek Nowak"),
    (4, 480, 540, "Aktualizacja programu", "tech", "wszystkie serwery", "Paweł Zieliński"),
    (4, 1320, 1500, "Praca nocna na serwerze", "tech", "serwer-2", "Paweł Zieliński"),
    (7, 540, 585, "Odprawa zespołu", "meet", "Sala 2", "Anna Kowalska"),
    (8, 660, 720, "Zebranie działu", "meet", "Aula", "Anna Kowalska"),
    (9, 600, 660, "Odbiór monitorów", "tech", "magazyn", "Marek Nowak"),
    (-6, 600, 660, "Test odtwarzania kopii", "tech", "serwer-2", "Paweł Zieliński"),
    (-4, 780, 870, "Spotkanie z fizykiem", "meet", "Radiologia", "Ewa Wiśniewska"),
    (-11, 540, 600, "Audyt uprawnień", "work", "", "Joanna Lis"),
    (14, 540, 600, "Plan na styczeń", "meet", "Sala 2", "Anna Kowalska"),
];
/// Whole days: the first one, how many, what, kind, who.
const LONG: [(i64, i64, &str, &str, &str); 4] =
    [(0, 3, "Przegląd rezonansu", "tech", "Ewa Wiśniewska"), (2, 1, "Dyżur: Marek Nowak", "duty", "Marek Nowak"), (3, 6, "Dyżur: Joanna Lis", "duty", "Joanna Lis"), (10, 2, "Konferencja", "teach", "Anna Kowalska")];

fn rows(locale: &Locale, today: i64) -> Memory {
    let kinds = [Choice::new("meet", "spotkanie", Tone::Data(1)), Choice::new("work", "praca", Tone::Data(5)), Choice::new("tech", "serwis", Tone::Data(2)), Choice::new("teach", "szkolenie", Tone::Data(4)), Choice::new("duty", "dyżur", Tone::Data(3))];
    let mut memory = Memory::new(vec![
        Field::new("title", "Nazwa", FieldKind::Text).required(),
        Field::new("from", "Początek", FieldKind::Time { clock: true }).required(),
        Field::new("to", "Koniec", FieldKind::Time { clock: true }).required(),
        Field::new("kind", "Rodzaj", FieldKind::Choice(kinds.to_vec().into())),
        Field::new("place", "Miejsce", FieldKind::Text),
        Field::new("who", "Prowadzi", FieldKind::Person),
    ]);
    let monday = today - locale.weekday(today) as i64;
    let words = |says: &str| if says.is_empty() { Value::Missing } else { Value::Text(says.into()) };
    let mut next = 0;
    let mut push = |from: i64, to: i64, title: &str, kind: &str, place: &str, who: &str| {
        next += 1;
        memory.push(Id::Number(next), vec![words(title), Value::Time(from), Value::Time(to), words(kind), words(place), words(who)]);
    };
    for (day, from, to, title, kind, place, who) in ROWS {
        push(locale.moment(monday + day, from), locale.moment(monday + day, to), title, kind, place, who);
    }
    for (day, many, title, kind, who) in LONG {
        push(locale.midnight(monday + day), locale.midnight(monday + day + many), title, kind, "", who);
    }
    memory
}

impl Agenda {
    pub fn new(locale: Locale, now: i64) -> Agenda {
        let line: Line = Rc::new(RefCell::default());
        let source = Far { inner: rows(&locale, locale.day_of(now)), line: line.clone(), refuses: "Pracownia jest wtedy zajęta." };
        let calendar = Calendar::new(Rc::new(source), locale, "Kalendarz zespołu", "title", "from", "to").kind("kind").note("place").facts(&["place", "who", "kind"]);
        Agenda { calendar: Nested::new("agenda", calendar), line }
    }

    pub fn view(&self) -> Node<CalendarMsg> {
        parts::stack([parts::card("Kalendarz".into(), Some(text("tv-quiet", "Przeciągnij wydarzenie albo zaznacz wolne godziny"))).child(boxed("").place(Place::H(660.0)).child(self.calendar.view(|message| message)))])
    }

    pub fn update(&mut self, message: CalendarMsg, cx: &mut Cx<CalendarMsg>) {
        let told = self.calendar.update(message, cx, |message| message);
        for (ticket, answer) in self.line.borrow_mut().drain(..) {
            cx.after(ANSWER_MS, CalendarMsg::Data(ticket, answer));
        }
        if told.iter().any(|(name, _)| *name == "open") {
            cx.say(Say::new(Tone::Info, "Tu otworzy się całe wydarzenie"));
        }
    }
}
