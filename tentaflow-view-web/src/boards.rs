// =============================================================================
// File: tentaflow-view-web/src/boards.rs
// Purpose: The boards of the catalogue: tasks of a team, whose every change is
//          answered after a moment and sometimes refused, and purchases with the
//          sum of money in every column.
// =============================================================================

use std::cell::RefCell;
use std::rc::Rc;

use tentaflow_view::board::{Board, BoardMsg};
use tentaflow_view::data::{Answer, Can, Change, Choice, Facets, Field, FieldKind, Id, Memory, Page, Query, Record, Reply, Source, Ticket, Tone, Value};
use tentaflow_view::grid::Action;
use tentaflow_view::node::{boxed, Node, Place};
use tentaflow_view::parts;
use tentaflow_view::{Cx, Locale, Nested, Say, Str, Told};

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;
pub const ANSWER_MS: u32 = 450;

/// Answers on their way.
pub type Line = Rc<RefCell<Vec<(Ticket, Answer)>>>;

/// Asks somebody far away about every change.
pub struct Far {
    pub inner: Memory,
    pub line: Line,
    /// What it says to the one change it does not like.
    pub refuses: &'static str,
}

/// One card may not be finished yet; nothing may happen at night on a Tuesday.
fn is_refused(change: &Change) -> bool {
    match change {
        Change::Put { id: Id::Number(3), value, .. } => value.text() == Some("done"),
        Change::Edit { id: Id::Number(3), values } => values.iter().any(|(field, value)| &**field == "from" && value.number().is_some_and(|ms| (ms as i64).rem_euclid(DAY) < 5 * HOUR + HOUR / 2)),
        _ => false,
    }
}

impl Source for Far {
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
        let answer = if is_refused(change) {
            Answer::Refused(self.refuses.into())
        } else {
            match self.inner.apply(change, ticket) {
                Reply::Now(Ok(rows)) => Answer::Saved(rows),
                Reply::Now(Err(why)) => Answer::Refused(why),
                Reply::Later => return Reply::Later,
            }
        };
        self.line.borrow_mut().push((ticket, answer));
        Reply::Later
    }
}

#[derive(Clone, Debug)]
pub enum BoardsMsg {
    Tasks(BoardMsg),
    Buys(BoardMsg),
}

pub struct Boards {
    tasks: Nested<Board>,
    buys: Nested<Board>,
    line: Line,
}

fn text(says: &str) -> Value {
    if says.is_empty() { Value::Missing } else { Value::Text(says.into()) }
}

fn tasks(now: i64) -> Memory {
    let states = [Choice::new("todo", "Do zrobienia", Tone::Info), Choice::new("run", "W toku", Tone::Accent), Choice::new("check", "Do sprawdzenia", Tone::Warn), Choice::new("done", "Gotowe", Tone::Good)];
    let kinds = [Choice::new("bug", "usterka", Tone::Bad).icon("warning"), Choice::new("high", "pilne", Tone::Warn).icon("flag"), Choice::new("idea", "pomysł", Tone::Data(1)).icon("sparkles")];
    let mut memory = Memory::new(vec![
        Field::new("title", "Zadanie", FieldKind::Text).required(),
        Field::new("state", "Stan", FieldKind::Choice(states.to_vec().into())),
        Field::new("kind", "Rodzaj", FieldKind::Choice(kinds.to_vec().into())),
        Field::new("tags", "Etykiety", FieldKind::Tags),
        Field::new("until", "Termin", FieldKind::Time { clock: false }),
        Field::new("who", "Kto", FieldKind::Person),
    ]);
    let rows: [(&str, &str, &str, &[&str], i64, &str); 14] = [
        ("Raport dawek dla radiologii", "todo", "high", &[], 4, "Anna Kowalska"),
        ("Nowa kolumna w tabeli badania", "todo", "", &["tabele"], 99, "Marek Nowak"),
        ("Połączenie z rejestrem nowotworów", "run", "bug", &[], 0, "Ewa Wiśniewska"),
        ("Kopia zapasowa na serwer-2", "check", "", &["serwer"], 1, "Anna Kowalska"),
        ("Opis zbioru onkologia: skąd są dane i kto za nie odpowiada", "todo", "", &["tabele", "opis"], 6, "Joanna Lis"),
        ("Agent, który przypomina o przeglądach aparatów", "todo", "idea", &[], 99, "Paweł Zieliński"),
        ("Dwa razy ten sam pacjent po scaleniu", "run", "bug", &[], -2, "Marek Nowak"),
        ("Uprawnienia dla stażystów", "check", "", &[], 0, "Joanna Lis"),
        ("Ekran dyżuru na telefonie", "todo", "", &[], 9, "Paweł Zieliński"),
        ("Zestawienie kosztów leków", "done", "", &["raport"], -6, "Anna Kowalska"),
        ("Nowy certyfikat serwera", "done", "", &["serwer"], -3, "Paweł Zieliński"),
        ("Czas oczekiwania na opis", "todo", "", &["raport"], 12, "Ewa Wiśniewska"),
        ("Szkolenie z zapytań", "todo", "", &[], 15, "Marek Nowak"),
        ("Słownik jednostek", "todo", "", &["tabele"], 99, ""),
    ];
    for (nth, (title, state, kind, tags, until, who)) in rows.into_iter().enumerate() {
        let tags: Rc<[Str]> = tags.iter().map(|tag| Str::from(*tag)).collect();
        let until = if until == 99 { Value::Missing } else { Value::Time(now + until * DAY) };
        memory.push(Id::Number(nth as u64 + 1), vec![text(title), text(state), text(kind), Value::Many(tags), until, text(who)]);
    }
    memory
}

fn buys(now: i64) -> Memory {
    let steps = [Choice::new("ask", "Zapytania", Tone::Data(1)), Choice::new("offer", "Oferty", Tone::Data(5)), Choice::new("sign", "Umowa", Tone::Data(3)), Choice::new("come", "Dostawa", Tone::Data(2))];
    let mut memory = Memory::new(vec![
        Field::new("title", "Zakup", FieldKind::Text).required(),
        Field::new("step", "Etap", FieldKind::Choice(steps.to_vec().into())),
        Field::new("cost", "Kwota", FieldKind::Number { decimals: 0, unit: "zł".into() }),
        Field::new("until", "Termin", FieldKind::Time { clock: false }),
        Field::new("who", "Kto", FieldKind::Person),
    ]);
    let rows = [
        ("Drugi tomograf", "offer", 3_450_000.0, 40, "Ewa Wiśniewska"),
        ("Monitory opisowe, 12 szt.", "sign", 418_000.0, 9, "Marek Nowak"),
        ("Serwer do modeli", "ask", 260_000.0, 21, "Paweł Zieliński"),
        ("Przegląd rezonansu", "come", 74_500.0, 3, "Ewa Wiśniewska"),
        ("Licencje bazy leków", "ask", 38_900.0, 30, "Joanna Lis"),
        ("Dyski do archiwum", "come", 126_000.0, 6, "Paweł Zieliński"),
        ("Fartuchy ochronne", "offer", 21_300.0, 12, "Joanna Lis"),
    ];
    for (nth, (title, step, cost, until, who)) in rows.into_iter().enumerate() {
        memory.push(Id::Number(nth as u64 + 1), vec![text(title), text(step), Value::Number(cost), Value::Time(now + until * DAY), text(who)]);
    }
    memory
}

impl Boards {
    pub fn new(locale: Locale, now: i64) -> Boards {
        let line = Line::default();
        let actions = vec![Action { id: "copy".into(), label: "Skopiuj odnośnik".into(), icon: "copy", danger: false }, Action { id: "drop".into(), label: "Usuń kartę".into(), icon: "trash", danger: true }];
        let tasks = Board::new(Rc::new(Far { inner: tasks(now), line: line.clone(), refuses: "Najpierw ktoś musi sprawdzić to połączenie." }), locale.clone(), "Zadania zespołu danych", "state", "title").marks(&["kind", "tags"]).facts(&["until"]).who("who").most("run", 3).actions(actions);
        let buys = Board::new(Rc::new(buys(now)), locale, "Zakupy", "step", "title").facts(&["cost", "until"]).who("who").sum("cost");
        Boards { tasks: Nested::new("tasks", tasks), buys: Nested::new("buys", buys), line }
    }

    pub fn view(&self) -> Node<BoardsMsg> {
        let about = |says: &str| tentaflow_view::node::text("tv-quiet", says);
        parts::stack([
            parts::card("Tablica zadań".into(), Some(about("Weź kartę myszą, przytrzymaj palcem albo naciśnij spację"))).child(boxed("").place(Place::H(430.0)).child(self.tasks.view(BoardsMsg::Tasks))),
            parts::card("Etapy z kwotami".into(), Some(about("Suma w kolumnie zmienia się razem z kartami"))).child(boxed("").place(Place::H(300.0)).child(self.buys.view(BoardsMsg::Buys))),
        ])
    }

    pub fn update(&mut self, message: BoardsMsg, cx: &mut Cx<BoardsMsg>) {
        let told = match message {
            BoardsMsg::Tasks(message) => {
                let told = self.tasks.update(message, cx, BoardsMsg::Tasks);
                for (ticket, answer) in self.line.borrow_mut().drain(..) {
                    cx.after(ANSWER_MS, BoardsMsg::Tasks(BoardMsg::Data(ticket, answer)));
                }
                told
            }
            BoardsMsg::Buys(message) => self.buys.update(message, cx, BoardsMsg::Buys),
        };
        for (name, _) in told as Vec<Told> {
            match name {
                "open" => cx.say(Say::new(Tone::Info, "Tu otworzy się karta")),
                "act" => cx.say(Say::new(Tone::Info, "Tu ekran zrobi to, co wybrano z menu")),
                _ => {}
            }
        }
    }
}
