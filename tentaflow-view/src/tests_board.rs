// =============================================================================
// File: tentaflow-view/src/tests_board.rs
// Purpose: Cards in columns, carried by the pointer and by the keyboard, with a
//          source that agrees, one that answers later and one that refuses.
// =============================================================================

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::board::{Board, BoardMsg};
use crate::data::{Answer, Can, Change, Choice, Facets, Field, FieldKind, Id, Memory, Page, Query, Record, Reply, Source, Ticket, Tone, Value};
use crate::node::{Event, On, Phase, Str};
use crate::paper::Desk;
use crate::Locale;

const NOW: i64 = 1_798_113_600_000;

fn memory(cards: &[(&str, &str, f64)]) -> Memory {
    let states = vec![Choice::new("todo", "Do zrobienia", Tone::Info), Choice::new("run", "W toku", Tone::Accent), Choice::new("done", "Gotowe", Tone::Good)];
    let mut memory = Memory::new(vec![
        Field::new("title", "Zadanie", FieldKind::Text).required(),
        Field::new("state", "Stan", FieldKind::Choice(states.into())),
        Field::new("cost", "Koszt", FieldKind::Number { decimals: 0, unit: "zł".into() }),
    ]);
    for (nth, (title, state, cost)) in cards.iter().enumerate() {
        memory.push(Id::Number(nth as u64 + 1), vec![Value::Text((*title).into()), Value::Text((*state).into()), Value::Number(*cost)]);
    }
    memory
}

const CARDS: [(&str, &str, f64); 5] = [("a", "todo", 10.0), ("b", "todo", 20.0), ("c", "run", 5.0), ("d", "todo", 40.0), ("e", "run", 1.0)];

/// Keeps every question about a change; the test answers it.
struct Slow {
    inner: Memory,
    /// No card can be read.
    down: Cell<bool>,
    asked: RefCell<Vec<(Ticket, Change)>>,
}

impl Source for Slow {
    fn fields(&self) -> Rc<[Field]> {
        self.inner.fields()
    }
    fn can(&self) -> Can {
        self.inner.can()
    }
    fn load(&self, query: &Query, ticket: Ticket) -> Reply<Page> {
        if self.down.get() { Reply::Later } else { self.inner.load(query, ticket) }
    }
    fn facets(&self, field: &str, query: &Query, ticket: Ticket) -> Reply<Option<Facets>> {
        self.inner.facets(field, query, ticket)
    }
    fn apply(&self, change: &Change, ticket: Ticket) -> Reply<Result<Vec<Rc<Record>>, Str>> {
        self.asked.borrow_mut().push((ticket, change.clone()));
        Reply::Later
    }
}

fn board(source: Rc<dyn Source>) -> Desk<Board> {
    Desk::new(Board::new(source, Locale::new("pl").now(|| NOW), "Zadania", "state", "title"))
}

/// The titles of every column, as they stand on the screen.
fn stand(desk: &Desk<Board>) -> String {
    let paper = &desk.paper;
    paper
        .having("tv-lane__list")
        .into_iter()
        .map(|list| {
            let seen = paper.inside(list).into_iter().filter(|id| paper.has(*id, "tv-place__slot") || paper.has(*id, "tv-place") && !paper.has(*id, "is-away"));
            seen.map(|id| if paper.has(id, "tv-place__slot") { "_".to_owned() } else { paper.words(id) }).collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("|")
}

fn counts(desk: &Desk<Board>) -> Vec<String> {
    desk.paper.having("tv-roll").into_iter().map(|id| desk.paper.attr(id, "aria-label").to_owned()).collect()
}

/// The pointer takes the card.
fn take(desk: &mut Desk<Board>, title: &str) -> u32 {
    let card = desk.says("tv-place", title);
    assert!(desk.event(card, On::Drag, Event { phase: Phase::Start, x: 100.0, y: 50.0, in_x: 10.0, in_y: 5.0, width: 240.0, height: 80.0, ..Event::default() }));
    card
}

fn over(desk: &mut Desk<Board>, lane: usize, nth: usize) {
    let list = desk.paper.having("tv-lane__list")[lane];
    desk.event(list, On::Over, Event { phase: Phase::Move, nth, ..Event::default() });
}

fn drop(desk: &mut Desk<Board>, card: u32) {
    desk.event(card, On::Drag, Event { phase: Phase::End, ..Event::default() });
}

#[test]
fn a_card_goes_where_it_is_let_go_and_the_source_keeps_the_order() {
    let source = Rc::new(memory(&CARDS));
    let mut desk = board(source.clone());
    assert_eq!(stand(&desk), "abd|ce|");
    let card = take(&mut desk, "a");
    assert_eq!(stand(&desk), "_bd|ce|", "its place waits for it");
    assert_eq!(desk.paper.place(desk.paper.having("tv-place__slot")[0], "h"), 80.0);
    let carried = desk.paper.having("tv-carried")[0];
    assert_eq!((desk.paper.place(carried, "x"), desk.paper.place(carried, "y")), (90.0, 45.0));
    desk.event(card, On::Drag, Event { phase: Phase::Move, x: 400.0, y: 90.0, in_x: 310.0, ..Event::default() });
    assert_eq!(desk.paper.place(carried, "x"), 390.0, "it hangs where it was taken");
    over(&mut desk, 1, 1);
    assert_eq!(stand(&desk), "bd|c_e|");
    assert_eq!(counts(&desk), ["2", "3", "0"], "how it will be");
    drop(&mut desk, card);
    assert_eq!(stand(&desk), "bd|cae|");
    assert_eq!(desk.told, ["moved"]);
    assert!(desk.paper.having("tv-carried").is_empty());
    assert_eq!(stand(&board(source)), "bd|cae|", "the same from the beginning");
}

#[test]
fn in_its_own_column_the_places_are_counted_without_it() {
    let mut desk = board(Rc::new(memory(&CARDS)));
    let card = take(&mut desk, "a");
    over(&mut desk, 0, 1);
    assert_eq!(stand(&desk), "b_d|ce|");
    over(&mut desk, 0, 9);
    assert_eq!(stand(&desk), "bd_|ce|");
    drop(&mut desk, card);
    assert_eq!(stand(&desk), "bda|ce|");
    let card = take(&mut desk, "d");
    drop(&mut desk, card);
    assert_eq!(desk.told, ["moved"], "put down where it was, nothing happened");
}

#[test]
fn beside_the_board_and_on_escape_it_goes_home() {
    let mut desk = board(Rc::new(memory(&CARDS)));
    let card = take(&mut desk, "b");
    over(&mut desk, 2, 0);
    assert_eq!(stand(&desk), "ad|ce|_");
    let list = desk.paper.having("tv-lane__list")[2];
    desk.event(list, On::Over, Event { phase: Phase::Cancel, ..Event::default() });
    assert_eq!(stand(&desk), "a_d|ce|");
    over(&mut desk, 2, 0);
    desk.event(card, On::Drag, Event { phase: Phase::Cancel, ..Event::default() });
    assert_eq!(stand(&desk), "abd|ce|");
    assert!(desk.told.is_empty());
}

#[test]
fn a_refused_card_goes_back_and_a_late_answer_changes_nothing_else() {
    let slow = Rc::new(Slow { inner: memory(&CARDS), down: Cell::default(), asked: RefCell::default() });
    let mut desk = board(slow.clone());
    let card = take(&mut desk, "b");
    over(&mut desk, 1, 0);
    drop(&mut desk, card);
    assert_eq!(stand(&desk), "ad|bce|", "at once, before anybody answered");
    let card = take(&mut desk, "d");
    over(&mut desk, 2, 0);
    drop(&mut desk, card);
    let asked = slow.asked.borrow().clone();
    assert_eq!(asked[0].1, Change::Put { id: Id::Number(2), field: "state".into(), value: Value::Text("run".into()), before: Some(Id::Number(3)) });
    assert_eq!(asked[1].1, Change::Put { id: Id::Number(4), field: "state".into(), value: Value::Text("done".into()), before: None });
    desk.send(BoardMsg::Data(asked[0].0, Answer::Refused("Nie teraz.".into())));
    assert_eq!(stand(&desk), "ab|ce|d");
    assert_eq!(counts(&desk), ["2", "2", "1"]);
    assert_eq!(desk.news.last().map(|says| &**says), Some("Karta wróciła na miejsce"));
    desk.send(BoardMsg::Data(asked[1].0, Answer::Saved(Vec::new())));
    assert_eq!(stand(&desk), "ab|ce|d");
}

#[test]
fn columns_that_cannot_be_read_say_so_and_ask_again() {
    let slow = Rc::new(Slow { inner: memory(&CARDS), down: Cell::new(true), asked: RefCell::default() });
    let mut desk = board(slow.clone());
    for ticket in 1..=3 {
        desk.send(BoardMsg::Data(Ticket(ticket), Answer::Refused("Serwer nie odpowiada.".into())));
    }
    assert_eq!(desk.words("tv-nothing__says"), ["Serwer nie odpowiada."; 3]);
    slow.down.set(false);
    desk.press(desk.says("tv-btn", "Spróbuj ponownie"));
    assert_eq!(stand(&desk), "abd|ce|");
    // The cards stay when they cannot be read again, and it is said once.
    slow.down.set(true);
    desk.send(BoardMsg::Data(Ticket(0), Answer::Changed));
    for ticket in 7..=9 {
        desk.send(BoardMsg::Data(Ticket(ticket), Answer::Refused("Serwer nie odpowiada.".into())));
    }
    assert_eq!(stand(&desk), "abd|ce|");
    assert_eq!(desk.news, ["Nie udało się wczytać".into()] as [Str; 1]);
}

#[test]
fn the_keyboard_carries_too_and_says_where() {
    let mut desk = board(Rc::new(memory(&CARDS)));
    let press = |desk: &mut Desk<Board>, title: &str, key: &str| {
        let card = desk.says("tv-slip", title);
        assert!(desk.event(card, On::Key, Event { text: key.into(), own: true, ..Event::default() }), "{key}");
    };
    let heard = |desk: &Desk<Board>| desk.words("tv-aloud").concat();
    press(&mut desk, "b", " ");
    assert!(heard(&desk).starts_with("Trzymasz kartę b. Kolumna Do zrobienia, miejsce 2 z 3."), "{}", heard(&desk));
    press(&mut desk, "b", "ArrowRight");
    assert_eq!(heard(&desk), "b: kolumna W toku, miejsce 2 z 3");
    assert_eq!(stand(&desk), "ad|cbe|");
    press(&mut desk, "b", "ArrowRight");
    assert_eq!(stand(&desk), "ad|ce|b", "the last place of a shorter column");
    press(&mut desk, "b", "ArrowLeft");
    press(&mut desk, "b", " ");
    assert_eq!(stand(&desk), "ad|bce|");
    assert_eq!(heard(&desk), "Karta b jest w kolumnie W toku, miejsce 1 z 3");
    press(&mut desk, "b", " ");
    press(&mut desk, "b", "End");
    press(&mut desk, "b", "Escape");
    assert_eq!(stand(&desk), "ad|bce|");
    assert_eq!(desk.told, ["moved"]);
    // Without a card in hand the arrows go from one to another.
    press(&mut desk, "a", "ArrowRight");
    assert_eq!(desk.keyboard, Some("card/2".into()));
}

#[test]
fn the_sum_and_the_limit_go_with_the_card() {
    let desk = Board::new(Rc::new(memory(&CARDS)), Locale::new("pl"), "Zadania", "state", "title").sum("cost").most("run", 2);
    let mut desk = Desk::new(desk);
    let sums = |desk: &Desk<Board>| desk.words("tv-lane__sum").iter().map(|sum| sum.replace('\u{a0}', " ")).collect::<Vec<_>>();
    assert_eq!(sums(&desk), ["70 zł", "6 zł", "0 zł"]);
    assert_eq!(counts(&desk), ["3", "2/2", "0"]);
    let card = take(&mut desk, "d");
    over(&mut desk, 1, 0);
    assert_eq!(desk.paper.attr(desk.paper.having("tv-count")[1], "data-tone"), "bad", "one too many");
    drop(&mut desk, card);
    assert_eq!(sums(&desk), ["30 zł", "46 zł", "0 zł"]);
}

#[test]
fn a_long_column_is_read_in_parts_and_a_card_at_its_end_has_a_place() {
    let names: Vec<String> = (0..200).map(|nth| format!("k{nth:03};")).collect();
    let mut cards: Vec<(&str, &str, f64)> = names.iter().map(|name| (&**name, "todo", 0.0)).collect();
    cards.push(("x;", "run", 0.0));
    let source = Rc::new(memory(&cards));
    let mut desk = board(source.clone());
    let many = |desk: &Desk<Board>| stand(desk).split('|').next().map_or(0, |lane| lane.matches(';').count());
    assert_eq!((many(&desk), counts(&desk)[0].as_str()), (60, "200"));
    let card = take(&mut desk, "x;");
    over(&mut desk, 0, 60);
    drop(&mut desk, card);
    let button = desk.says("tv-btn", "Pokaż kolejne 60");
    desk.press(button);
    assert_eq!(many(&desk), 120);
    let lane = stand(&desk);
    assert!(lane.contains("k059;x;k060;"), "{lane}");
}

#[test]
fn a_new_card_is_written_at_the_end_and_the_next_one_right_after_it() {
    let mut desk = board(Rc::new(memory(&CARDS)));
    let plus = desk.paper.having("tv-btn")[1];
    desk.press(plus);
    let field = desk.paper.having("tv-lane__write")[0];
    desk.type_in(field, "  f ");
    desk.event(field, On::Key, Event { text: "Enter".into(), ..Event::default() });
    assert_eq!(stand(&desk), "abd|cef|");
    assert_eq!(desk.paper.attr(desk.paper.having("tv-lane__write")[0], "value"), "");
    desk.event(field, On::Key, Event { text: "Enter".into(), ..Event::default() });
    assert_eq!(stand(&desk), "abd|cef|", "an empty one is no card");
}

#[test]
fn the_menu_sends_a_card_to_a_column() {
    let mut desk = board(Rc::new(memory(&CARDS)));
    let card = desk.says("tv-slip", "d");
    desk.event(card, On::Menu, Event { x: 5.0, y: 6.0, ..Event::default() });
    assert_eq!(desk.words("tv-item"), ["Otwórz", "Na początek kolumny", "Do zrobienia", "W toku", "Gotowe"]);
    let item = desk.says("tv-item", "Gotowe");
    desk.press(item);
    assert_eq!(stand(&desk), "ab|ce|d");
    assert!(desk.paper.having("tv-pop").is_empty());
}
