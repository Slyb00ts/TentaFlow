// =============================================================================
// File: tentaflow-view/src/grid/tests.rs
// Purpose: The grid in front of a person: what they press and type, and what
//          they can read afterwards. Every step also compares the screen changed
//          bit by bit with one drawn from nothing (see paper.rs).
// =============================================================================

use std::cell::RefCell;

use super::*;
use crate::data::{Can, Choice, Facets, Memory, Page, Query, Reply, Right, Tone};
use crate::node::{Event, On, Phase};
use crate::paper::Desk;

const DAY: i64 = 86_400_000;
const NEWEST: i64 = 1_798_117_080_000; // 2026-12-24 12:58 UTC

fn fields() -> Vec<Field> {
    let kinds: Rc<[Choice]> = Rc::from([Choice::new("ct", "Tomografia", Tone::Data(1)), Choice::new("mr", "Rezonans", Tone::Data(2))]);
    vec![
        Field::new("name", "Pacjent", FieldKind::Text).required(),
        Field::new("dose", "Dawka", FieldKind::Number { decimals: 1, unit: "mGy".into() }),
        Field::new("kind", "Rodzaj", FieldKind::Choice(kinds)),
        Field::new("when", "Data", FieldKind::Time { clock: true }),
    ]
}

/// `P-000`, `P-001`, ...: dose grows by one from 0 to 9, one day passes every
/// second row.
fn patients(rows: u64) -> Memory {
    let mut memory = Memory::new(fields());
    for at in 0..rows {
        memory.push(Id::Number(at), vec![
            Value::Text(format!("P-{at:03}").into()),
            Value::Number((at % 10) as f64),
            Value::Text(if at % 3 == 0 { "mr" } else { "ct" }.into()),
            Value::Time(NEWEST - at as i64 / 2 * DAY),
        ]);
    }
    memory
}

fn columns() -> Vec<Column> {
    vec![Column::new("name", 160.0).grow(1.0).role(Role::Title), Column::new("dose", 100.0), Column::new("kind", 120.0).role(Role::State), Column::new("when", 150.0)]
}

fn all_on() -> Options {
    Options {
        views: vec![View::Table, View::List, View::Tiles],
        on_phone: Some(View::List),
        search: true,
        sort: true,
        filter: true,
        resize: true,
        reorder: true,
        choose: true,
        select: Select::Many,
        add: true,
        edit: true,
        remove: true,
        noun: Some("badanie|badania|badań".into()),
        ..Options::default()
    }
}

fn desk_of(source: impl Source + 'static, options: Options, width: f64) -> Desk<Grid> {
    let mut desk = Desk::new(Grid::new(Rc::new(source), columns(), options, Locale::new("pl").now(|| NEWEST)));
    desk.send(Msg::Sized { width, height: 34.0 + 10.0 * 36.0 });
    desk
}

fn desk(rows: u64) -> Desk<Grid> {
    desk_of(patients(rows), all_on(), 1000.0)
}

/// Names of the rows from the top of the screen down.
fn names(desk: &Desk<Grid>) -> Vec<String> {
    let mut rows: Vec<(f64, String)> = desk.paper.having("tv-row").into_iter().chain(desk.paper.having("tv-card")).map(|id| {
        let name = desk.paper.having("tv-name").into_iter().find(|name| desk.live.listener(*name, On::Press).is_some() && within(desk, *name, id));
        (desk.paper.place(id, "y"), name.map_or(String::new(), |name| desk.paper.words(name)))
    }).collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter().map(|(_, name)| name).collect()
}

fn within(desk: &Desk<Grid>, id: u32, above: u32) -> bool {
    desk.paper.inside(above).contains(&id)
}

fn open_filter(desk: &mut Desk<Grid>, label: &str) {
    let head = desk.says("tv-th", label);
    let menu = desk.paper.having("tv-th__menu").into_iter().find(|menu| within(desk, *menu, head)).expect("the menu of the column");
    desk.press(menu);
}

fn sum(desk: &Desk<Grid>) -> String {
    desk.words("tv-sum").join("")
}

#[test]
fn only_the_seen_rows_exist_and_scrolling_shows_the_others() {
    let mut desk = desk(5000);
    assert_eq!(names(&desk)[..3], ["P-000", "P-001", "P-002"]);
    assert!(desk.paper.having("tv-row").len() < 30);
    desk.send(Msg::Scrolled { x: 0.0, y: 36.0 * 2500.0 });
    let shown = names(&desk);
    assert!(shown.contains(&"P-2500".into()) && shown.contains(&"P-2510".into()) && shown.len() < 30, "{shown:?}");
}

#[test]
fn a_head_sorts_one_way_the_other_way_and_not_at_all() {
    let mut desk = desk(30);
    let press = |desk: &mut Desk<Grid>| {
        let head = desk.says("tv-th", "Dawka");
        desk.press(head);
    };
    press(&mut desk);
    assert_eq!(names(&desk)[..4], ["P-000", "P-010", "P-020", "P-001"]);
    press(&mut desk);
    assert_eq!(names(&desk)[..4], ["P-009", "P-019", "P-029", "P-008"]);
    press(&mut desk);
    assert_eq!(names(&desk)[..3], ["P-000", "P-001", "P-002"]);
    let kind = desk.says("tv-th", "Rodzaj");
    desk.press(kind);
    let name = desk.says("tv-th", "Pacjent");
    desk.event(name, On::Press, Event { shift: true, ..Event::default() });
    desk.event(name, On::Press, Event { shift: true, ..Event::default() });
    assert_eq!(names(&desk)[..3], ["P-027", "P-024", "P-021"], "Rezonans first, and in it from the last name");
}

#[test]
fn a_number_is_narrowed_by_a_sentence() {
    let mut desk = desk(100);
    open_filter(&mut desk, "Dawka");
    let from = desk.paper.having("tv-field__input")[1];
    desk.type_in(from, "3");
    let to = desk.paper.having("tv-field__input")[2];
    desk.type_in(to, "4,5");
    desk.wait();
    assert_eq!((sum(&desk).as_str(), desk.words("tv-chip")), ("pasuje 20 badań", vec!["Dawka 3 do 4,5 mGy".to_owned()]));
    // Another sentence takes the value over.
    let ask = desk.paper.having("tv-ask")[0];
    desk.press(ask);
    let less = desk.says("tv-item", "mniejsze niż");
    desk.press(less);
    assert_eq!((sum(&desk).as_str(), desk.words("tv-chip")), ("pasuje 30 badań", vec!["Dawka < 3 mGy".to_owned()]));
    let out = desk.paper.having("tv-chip__out")[0];
    desk.press(out);
    assert_eq!(sum(&desk), "100 badań");
}

#[test]
fn a_number_is_narrowed_by_drawing_over_its_picture() {
    let mut desk = desk(100);
    open_filter(&mut desk, "Dawka");
    let bars = desk.paper.having("tv-spread__bars")[0];
    let many = desk.paper.having("tv-spread__bar").len() as f64;
    let drag = |phase, dx: f64| Event { phase, dx, in_x: 100.0 + dx, width: many * 10.0, ..Event::default() };
    desk.event(bars, On::Drag, drag(Phase::Start, 5.0));
    desk.event(bars, On::Drag, drag(Phase::End, 60.0));
    let lit = desk.paper.having("tv-spread__bar").into_iter().filter(|bar| desk.paper.has(*bar, "is-on")).count();
    assert!((6..=7).contains(&lit), "{lit} of {many} bars");
    assert!(sum(&desk).starts_with("pasuje"), "{}", sum(&desk));
}

#[test]
fn a_list_works_like_in_a_spreadsheet() {
    let mut desk = desk(90);
    open_filter(&mut desk, "Rodzaj");
    assert_eq!(desk.words("tv-choice"), ["Zaznacz wszystkie", "Tomografia tylko ta 60", "Rezonans tylko ta 30"]);
    let press = |desk: &mut Desk<Grid>, words: &str| {
        let row = desk.says("tv-choice__press", words);
        desk.press(row);
    };
    press(&mut desk, "Tomografia");
    assert_eq!((sum(&desk).as_str(), desk.words("tv-chip")), ("pasuje 30 badań", vec!["Rodzaj Rezonans".to_owned()]));
    press(&mut desk, "Tomografia");
    assert_eq!(sum(&desk), "90 badań", "everything chosen is no filter");
    let every = desk.paper.having("is-all")[0];
    desk.press(every);
    assert_eq!(sum(&desk), "pasuje 0 badań");
    press(&mut desk, "Rezonans");
    assert_eq!(sum(&desk), "pasuje 30 badań");
    let only = desk.paper.having("tv-choice__only")[0];
    desk.press(only);
    assert_eq!((sum(&desk).as_str(), desk.words("tv-chip")), ("pasuje 60 badań", vec!["Rodzaj Tomografia".to_owned()]));
}

#[test]
fn numbers_and_days_have_a_list_too() {
    let mut desk = desk(100);
    open_filter(&mut desk, "Dawka");
    let list = desk.says("tv-switcher__one", "Lista");
    desk.press(list);
    assert_eq!(desk.words("tv-choice").len(), 11);
    let three = desk.says("tv-choice__press", "3,0 mGy");
    desk.press(three);
    assert_eq!(sum(&desk), "pasuje 90 badań");
    desk.send(Msg::Widen);
    desk.send(Msg::Close);

    // 50 days: December and November, opened to their days.
    open_filter(&mut desk, "Data");
    let list = desk.says("tv-switcher__one", "Lista");
    desk.press(list);
    assert_eq!(desk.words("is-part"), ["grudzień 2026 tylko ta 48", "listopad 2026 tylko ta 52"]);
    let december = desk.says("tv-choice__press", "grudzień 2026");
    desk.press(december);
    assert_eq!((sum(&desk).as_str(), desk.words("tv-chip")), ("pasuje 52 badania", vec!["Data bez: 2026-12-01 do 2026-12-24".to_owned()]));
    let turn = desk.paper.having("tv-turn")[1];
    desk.press(turn);
    let day = desk.says("tv-choice__press", "2026-11-20");
    desk.press(day);
    assert_eq!(desk.words("tv-chip"), ["Data 2026-11-05 do 2026-11-19, 2026-11-21 do 2026-11-30"].map(|says| says.to_owned()), "a day taken out of the middle leaves two ranges");
}

#[test]
fn many_years_begin_with_years() {
    let mut desk = desk(2000);
    open_filter(&mut desk, "Data");
    let list = desk.says("tv-switcher__one", "Lista");
    desk.press(list);
    assert_eq!(desk.words("tv-choice__name")[..4], ["Zaznacz wszystkie", "2026", "2025", "2024"]);
    let turn = desk.paper.having("tv-turn")[0];
    desk.press(turn);
    assert_eq!(desk.words("tv-choice__name")[2], "grudzień 2026");
}

#[test]
fn a_cell_is_changed_in_place_and_a_wrong_value_stays_open() {
    let mut desk = desk(20);
    let cell = desk.paper.having("tv-td")[1];
    desk.event(cell, On::Double, Event::default());
    let input = |desk: &Desk<Grid>| desk.paper.having("tv-edit__input")[0];
    let field = input(&desk);
    desk.type_in(field, "dużo");
    desk.event(field, On::Key, Event { text: "Enter".into(), ..Event::default() });
    assert_eq!(desk.words("tv-says"), ["Wpisz liczbę, na przykład 12,5"]);
    let field = input(&desk);
    desk.type_in(field, "12,5");
    desk.event(field, On::Key, Event { text: "Enter".into(), ..Event::default() });
    assert_eq!(desk.words("tv-td")[1], "12,5");
    assert!(desk.paper.having("tv-edit__input").is_empty() && desk.told.contains(&"changed"));
    assert_eq!(desk.control.active, Some((1, 1)), "Enter goes a row down");
}

#[test]
fn the_keyboard_walks_chooses_and_types() {
    let mut desk = desk(200);
    for key in ["ArrowDown", "ArrowDown", "ArrowRight"] {
        desk.key(key);
    }
    let start = desk.control.active.expect("a cell");
    desk.key("PageDown");
    let after = desk.control.active.expect("a cell");
    assert!(after.0 > start.0 + 5 && after.1 == start.1);
    desk.key("End");
    desk.key(" ");
    assert_eq!(desk.words("tv-float__says"), ["1 zaznaczony"]);
    desk.key("Escape");
    assert!(!desk.key("Tab"), "a key that means nothing here stays with the browser");
}

#[test]
fn chosen_rows_are_removed_and_brought_back() {
    let mut desk = desk(50);
    let lead = |desk: &Desk<Grid>, at: usize| desk.paper.having("tv-lead")[at];
    let first = lead(&desk, 2);
    desk.press(first);
    let last = lead(&desk, 5);
    desk.event(last, On::Press, Event { shift: true, ..Event::default() });
    assert_eq!(desk.words("tv-float__says"), ["4 zaznaczone"]);
    let remove = desk.says("tv-btn--danger", "Usuń");
    desk.press(remove);
    assert_eq!((sum(&desk).as_str(), desk.words("tv-float__says")), ("46 badań", vec!["Usunięto 4 wiersze".to_owned()]));
    let undo = desk.says("tv-btn", "Cofnij");
    desk.press(undo);
    assert_eq!((sum(&desk).as_str(), &names(&desk)[..5]), ("50 badań", &["P-000", "P-001", "P-002", "P-003", "P-004"].map(String::from)[..]));
}

#[test]
fn chosen_rows_go_to_a_spreadsheet() {
    let mut desk = desk(400);
    for at in [3, 1] {
        let lead = desk.paper.having("tv-lead")[at];
        desk.press(lead);
    }
    let copy = desk.says("tv-btn", "Kopiuj");
    desk.press(copy);
    let text = |desk: &Desk<Grid>| desk.copied.last().cloned().unwrap_or_default();
    assert_eq!(text(&desk), "P-000\t0,0\tRezonans\t2026-12-24 12:58\nP-002\t2,0\tTomografia\t2026-12-23 12:58");
    assert_eq!(desk.words("tv-float__says"), ["Skopiowano 2 wiersze"]);
    desk.wait();
    assert_eq!(desk.words("tv-float__says"), ["2 zaznaczone"]);
    // Everything, also what was never on the screen, without the one taken out.
    desk.send(Msg::Unpick);
    desk.key("ArrowDown");
    desk.command("a");
    desk.key(" ");
    desk.command("c");
    assert_eq!((text(&desk).lines().count(), desk.words("tv-float__says")), (399, vec!["Skopiowano 399 wierszy".to_owned()]));
    // With nothing chosen the one value under the keyboard is taken.
    desk.key("Escape");
    desk.key("ArrowRight");
    desk.command("c");
    assert_eq!(text(&desk), "0,0", "a number a spreadsheet can count with");
}

#[test]
fn a_new_row_needs_what_is_required() {
    let mut desk = desk(3);
    desk.send(Msg::NewRow { under: None });
    desk.send(Msg::FormSave);
    assert_eq!(desk.words("is-wrong").last().map(String::as_str), Some("To pole musi być wypełnione"));
    let field = desk.paper.having("tv-field__input")[1];
    desk.type_in(field, "P-999");
    desk.send(Msg::FormSave);
    assert!(desk.paper.having("tv-window").is_empty());
    assert_eq!((sum(&desk).as_str(), names(&desk).last().map(String::as_str)), ("4 badania", Some("P-999")));
}

#[test]
fn columns_get_wider_move_and_hide() {
    let mut desk = desk(10);
    let heads = |desk: &Desk<Grid>| desk.words("tv-th__name");
    let size = desk.paper.having("tv-size")[1];
    let before = desk.control.widths()[1];
    desk.event(size, On::Drag, Event { phase: Phase::Start, dx: 4.0, ..Event::default() });
    desk.event(size, On::Drag, Event { phase: Phase::Move, dx: 40.0, ..Event::default() });
    desk.event(size, On::Drag, Event { phase: Phase::End, dx: 40.0, ..Event::default() });
    assert_eq!(desk.control.widths()[1], before + 40.0);
    desk.send(Msg::Show { field: "kind".into(), on: false });
    assert_eq!(heads(&desk), ["Pacjent", "Dawka", "Data"]);
    desk.send(Msg::Pin("when".into()));
    assert_eq!(heads(&desk), ["Data", "Pacjent", "Dawka"], "what is pinned stands first");
}

#[test]
fn a_phone_starts_with_a_list_and_shows_the_same_rows() {
    let desk = desk_of(patients(40), all_on(), 366.0);
    assert!(desk.paper.having("tv-row").is_empty());
    assert_eq!(names(&desk)[..2], ["P-000", "P-001"]);
    assert_eq!(desk.words("tv-note")[0], "Dawka 0,0 mGy · dziś 12:58");
}

#[test]
fn a_part_of_a_limit_warns_before_it_runs_out() {
    let limits = |width| {
        let fields = vec![Field::new("name", "Kto", FieldKind::Text), Field::new("used", "Zużyte", FieldKind::Number { decimals: 0, unit: "".into() }), Field::new("most", "Limit", FieldKind::Number { decimals: 0, unit: "".into() })];
        let mut memory = Memory::new(fields);
        for (at, (name, used)) in [("calm", 40.0), ("near", 80.0), ("full", 130.0)].into_iter().enumerate() {
            memory.push(Id::Number(at as u64), vec![Value::Text(name.into()), Value::Number(used), Value::Number(100.0)]);
        }
        let columns = vec![Column::new("name", 160.0).grow(1.0).role(Role::Title), Column::new("used", 200.0).look(Look::Of { whole: "most".into() }), Column::new("most", 100.0)];
        let mut desk = Desk::new(Grid::new(Rc::new(memory), columns, Options { on_phone: Some(View::List), ..Options::default() }, Locale::new("pl")));
        desk.send(Msg::Sized { width, height: 400.0 });
        desk
    };
    let desk = limits(900.0);
    let tones: Vec<_> = desk.paper.having("tv-bar").into_iter().map(|bar| desk.paper.attr(bar, "data-tone").to_owned()).collect();
    assert_eq!(tones, [Tone::Data(1).name(), Tone::Warn.name(), Tone::Bad.name()]);
    let phone = limits(366.0);
    assert_eq!(phone.words("tv-bar__says"), ["40 z 100", "80 z 100", "130 z 100"], "the limit is said beside the bar");
    assert!(phone.words("tv-note").is_empty(), "and not once more under the name: {:?}", phone.words("tv-note"));
}

#[test]
fn an_action_on_chosen_rows_waits_for_as_many_as_it_takes() {
    let actions = vec![Action::new("compare", "Porównaj dwa", "columns").on(Rows::Just(2)), Action::new("open", "Otwórz", "eye")];
    let mut desk = desk_of(patients(9), Options { actions, ..all_on() }, 1000.0);
    desk.send(Msg::Check { line: 1, shift: false });
    let compare = desk.says("tv-btn", "Porównaj dwa");
    assert!(desk.live.listener(compare, On::Press).is_none(), "one is too few");
    assert!(!desk.words("tv-btn").contains(&"Otwórz".into()), "what one row does is in its menu");
    desk.send(Msg::Check { line: 3, shift: false });
    let compare = desk.says("tv-btn", "Porównaj dwa");
    desk.press(compare);
    assert_eq!(desk.given.last(), Some(&("act", "comparex1,3x".to_owned())));
}

#[test]
fn another_table_of_the_same_kind_is_one_press_away() {
    let turns = (vec![("people".into(), "Osoby".into()), ("groups".into(), "Grupy".into())], 0);
    let mut desk = desk_of(patients(9), Options { turns, ..all_on() }, 1000.0);
    let groups = desk.says("tv-switcher__one", "Grupy");
    desk.press(groups);
    assert_eq!(desk.given.last(), Some(&("turn", "groups".to_owned())));
}

#[test]
fn a_tree_opens_and_closes() {
    let mut memory = Memory::new(fields()).tree();
    let row = |name: String| vec![Value::Text(name.into())];
    for top in 0..300u64 {
        memory.push(Id::Number(top), row(format!("t{top}")));
        for inner in 0..3 {
            memory.push_under(&Id::Number(top), Id::Number(1000 + top * 10 + inner), row(format!("t{top}.{inner}")));
        }
    }
    let mut desk = desk_of(memory, Options { views: vec![View::Table], ..Options::default() }, 1000.0);
    let turn = |desk: &mut Desk<Grid>, name: &str| {
        let row = desk.says("tv-row", name);
        let turn = desk.paper.having("tv-turn").into_iter().find(|turn| within(desk, *turn, row)).expect("an arrow");
        desk.press(turn);
    };
    turn(&mut desk, "t1");
    assert_eq!(names(&desk)[..6], ["t0", "t1", "t1.0", "t1.1", "t1.2", "t2"]);
    turn(&mut desk, "t0");
    assert_eq!(names(&desk)[..6], ["t0", "t0.0", "t0.1", "t0.2", "t1", "t1.0"]);
    desk.wait();
    turn(&mut desk, "t1");
    // What was closed is still seen while the rows below come over it.
    let gone = |desk: &Desk<Grid>| desk.words("is-gone").iter().map(|words| words[..4].to_owned()).collect::<Vec<_>>();
    assert_eq!(gone(&desk), ["t1.0", "t1.1", "t1.2"]);
    let below = desk.says("tv-row", "t2");
    assert_eq!((desk.paper.place(below, "y"), desk.paper.place(below, "slide")), (5.0 * 36.0, 3.0 * 36.0));
    assert!(desk.paper.has(below, "is-over") && !desk.paper.has(desk.says("tv-row", "t1"), "is-over"));
    // So do the rows that were below the screen.
    let far = desk.paper.having("tv-row").into_iter().map(|id| (desk.paper.place(id, "y") as i64, desk.paper.place(id, "slide"))).max_by_key(|(y, _)| *y);
    assert_eq!(far.expect("rows").1, 3.0 * 36.0);
    desk.wait();
    assert!(gone(&desk).is_empty());
    assert_eq!(names(&desk)[..6], ["t0", "t0.0", "t0.1", "t0.2", "t1", "t2"]);
    assert_eq!(desk.control.feed.len(), 303);
}

#[test]
fn turning_back_halfway_takes_the_same_rows_again() {
    let mut memory = Memory::new(fields()).tree();
    for top in 0..4u64 {
        memory.push(Id::Number(top), vec![Value::Text(format!("t{top}").into())]);
        memory.push_under(&Id::Number(top), Id::Number(100 + top), vec![Value::Text(format!("t{top}.0").into())]);
    }
    let mut desk = desk_of(memory, Options { views: vec![View::Table], ..Options::default() }, 1000.0);
    desk.send(Msg::Turn(1));
    desk.wait();
    let inner = desk.says("tv-row", "t1.0");
    desk.send(Msg::Turn(1));
    // The end of the rows is on the screen, so the frame gets lower with them.
    assert_eq!(desk.paper.words_of_place(desk.paper.having("tv-body")[0], "grow"), format!("{} {}", 5 * 36, 4 * 36));
    desk.send(Msg::Turn(1));
    assert_eq!(desk.says("tv-row", "t1.0"), inner);
    assert_eq!(desk.paper.place(inner, "slide"), 0.0);
    assert!(desk.words("is-gone").is_empty());
    assert_eq!(desk.paper.place(desk.says("tv-row", "t2"), "slide"), -36.0);
}

/// Answers when it is told to, in any order.
#[derive(Clone)]
struct Late {
    inner: Rc<Memory>,
    asked: Rc<RefCell<Vec<(Ticket, Answer)>>>,
}

impl Source for Late {
    fn fields(&self) -> Rc<[Field]> {
        self.inner.fields()
    }
    fn can(&self) -> Can {
        Can { near: false, ..self.inner.can() }
    }
    fn load(&self, query: &Query, ticket: Ticket) -> Reply<Page> {
        if let Reply::Now(page) = self.inner.load(query, ticket) {
            self.asked.borrow_mut().push((ticket, Answer::Page(page)));
        }
        Reply::Later
    }
    fn facets(&self, field: &str, query: &Query, ticket: Ticket) -> Reply<Option<Facets>> {
        if let Reply::Now(Some(facets)) = self.inner.facets(field, query, ticket) {
            self.asked.borrow_mut().push((ticket, Answer::Facets(Some(facets))));
        }
        Reply::Later
    }
    fn apply(&self, change: &Change, ticket: Ticket) -> Reply<Result<Vec<Rc<Record>>, Str>> {
        let answer = match change {
            Change::Set { value: Value::Number(n), .. } if *n > 50.0 => Answer::Refused("za dużo".into()),
            _ => match self.inner.apply(change, ticket) {
                Reply::Now(Ok(rows)) => Answer::Saved(rows),
                _ => Answer::Refused("nie".into()),
            },
        };
        self.asked.borrow_mut().push((ticket, answer));
        Reply::Later
    }
}

#[test]
fn answers_of_a_server_may_come_late_and_in_any_order() {
    let source = Late { inner: Rc::new(patients(1000)), asked: Rc::default() };
    let mut desk = desk_of(source.clone(), all_on(), 1000.0);
    let answer = |desk: &mut Desk<Grid>, newest_first: bool| {
        while !source.asked.borrow().is_empty() {
            let (ticket, answer) = {
                let mut asked = source.asked.borrow_mut();
                let at = if newest_first { asked.len() - 1 } else { 0 };
                asked.remove(at)
            };
            desk.send(Msg::Data(ticket, answer));
        }
    };
    answer(&mut desk, false);
    assert_eq!((sum(&desk).as_str(), names(&desk)[0].as_str()), ("1000 badań", "P-000"));

    // Two questions, and the answer to the first comes last.
    let head = desk.says("tv-th", "Dawka");
    desk.press(head);
    // Until the answer comes the rows stay as they were.
    assert_eq!(names(&desk)[0], "P-000");
    assert!(desk.paper.having("tv-wait").is_empty() && !desk.paper.having("is-old").is_empty());
    let old: Vec<_> = source.asked.borrow_mut().drain(..).collect();
    desk.press(head);
    answer(&mut desk, true);
    for (ticket, late) in old {
        desk.send(Msg::Data(ticket, late));
    }
    assert_eq!(names(&desk)[0], "P-009", "an old answer does not put the old order back");
    assert!(desk.paper.having("is-old").is_empty());

    // While a far part is read its rows are empty places, then they are filled.
    desk.send(Msg::Scrolled { x: 0.0, y: 36.0 * 700.0 });
    assert!(!desk.paper.having("tv-wait").is_empty());
    answer(&mut desk, true);
    assert!(desk.paper.having("tv-wait").is_empty());

    // What the server still keeps is not in the clipboard, and that is said.
    desk.command("a");
    desk.command("c");
    let says = desk.words("tv-float__says");
    assert!(says[0].contains("z 1000, reszta nie jest wczytana"), "{says:?}");
    desk.key("Escape");

    // A refusal says why, next to the value that stays as it was.
    let (line, was) = {
        let line = desk.control.line_at(desk.control.window.top) + 1;
        (line, desk.control.record(line).expect("a row").values[1].clone())
    };
    desk.send(Msg::Put { line, field: "dose".into(), value: Value::Number(70.0) });
    assert!(!desk.paper.having("is-waiting").is_empty());
    answer(&mut desk, false);
    assert_eq!(desk.words("tv-says"), ["za dużo"]);
    assert_eq!(desk.control.record(line).expect("a row").values[1], was);
}

#[test]
fn a_server_that_does_not_answer_is_asked_again_only_by_a_person() {
    let source = Late { inner: Rc::new(patients(1000)), asked: Rc::default() };
    let mut desk = desk_of(source.clone(), all_on(), 1000.0);
    let refuse = |desk: &mut Desk<Grid>| {
        for (ticket, _) in std::mem::take(&mut *source.asked.borrow_mut()) {
            desk.send(Msg::Data(ticket, Answer::Refused("Serwer nie odpowiada.".into())));
        }
    };
    let answer = |desk: &mut Desk<Grid>| {
        while let Some((ticket, answer)) = source.asked.borrow_mut().pop() {
            desk.send(Msg::Data(ticket, answer));
        }
    };
    refuse(&mut desk);
    assert!(source.asked.borrow().is_empty(), "it does not ask on and on");
    assert_eq!(desk.words("tv-nothing__title"), ["Nie udało się wczytać"]);
    assert_eq!(desk.words("tv-nothing__says"), ["Serwer nie odpowiada."]);
    desk.press(desk.says("tv-btn", "Spróbuj ponownie"));
    assert!(desk.words("tv-nothing__title").is_empty());
    answer(&mut desk);
    assert_eq!(names(&desk)[0], "P-000");

    // What is here stays when a far part does not come.
    desk.send(Msg::Scrolled { x: 0.0, y: 36.0 * 700.0 });
    refuse(&mut desk);
    assert!(source.asked.borrow().is_empty());
    assert_eq!(desk.words("tv-float__says"), ["Nie udało się wczytać"]);
    desk.send(Msg::Scrolled { x: 0.0, y: 0.0 });
    assert_eq!(names(&desk)[0], "P-000");
    desk.send(Msg::Scrolled { x: 0.0, y: 36.0 * 700.0 });
    desk.press(desk.says("tv-btn", "Spróbuj ponownie"));
    answer(&mut desk);
    assert!(desk.words("tv-float__says").is_empty() && desk.paper.having("tv-wait").is_empty());
}

#[test]
fn a_row_taken_back_from_a_server_is_there_again() {
    let source = Late { inner: Rc::new(patients(1000)), asked: Rc::default() };
    let mut desk = desk_of(source.clone(), all_on(), 1000.0);
    let answer = |desk: &mut Desk<Grid>| {
        while !source.asked.borrow().is_empty() {
            let (ticket, answer) = source.asked.borrow_mut().remove(0);
            desk.send(Msg::Data(ticket, answer));
        }
    };
    answer(&mut desk);
    let second = names(&desk)[1].clone();
    // The first one is in the head.
    desk.press(desk.paper.having("tv-lead")[2]);
    desk.press(desk.says("tv-btn--danger", "Usuń"));
    answer(&mut desk);
    assert_eq!(sum(&desk), "999 badań");
    let line = |desk: &Desk<Grid>| desk.control.record(1).and_then(|row| row.values[0].text().map(str::to_owned));
    assert_ne!(line(&desk).as_deref(), Some(&*second));
    desk.press(desk.says("tv-btn", "Cofnij"));
    answer(&mut desk);
    assert_eq!(sum(&desk), "1000 badań");
    assert_eq!(line(&desk).as_deref(), Some(&*second));
}

#[test]
fn parts_of_a_row_are_not_chosen_apart_from_it() {
    let mut memory = Memory::new(vec![Field::new("name", "Nazwa", FieldKind::Text)]).tree().read_only();
    let id = |name: &str| Id::Text(name.into());
    for name in ["Opis badania", "Triage"] {
        memory.push(id(name), vec![Value::Text(name.into())]);
    }
    for name in ["temperatura", "topik"] {
        memory.push_under(&id("Opis badania"), id(name), vec![Value::Text(name.into())]);
    }
    let options = Options { select: Select::Many, tops: true, quiet: true, on_phone: Some(View::Tree), ..Options::default() };
    let mut grid = Grid::new(Rc::new(memory), vec![Column::new("name", 200.0).role(Role::Title)], options, Locale::new("pl"));
    grid.feed().open_at_first([id("Opis badania")]);
    grid.choose_all();
    let mut desk = Desk::new(grid);
    desk.send(Msg::Sized { width: 1000.0, height: 600.0 });
    let picked = |desk: &Desk<Grid>| (desk.control.picked().count(2), desk.paper.having("is-picked").len());
    assert_eq!((desk.paper.having("tv-row").len(), picked(&desk)), (4, (2, 2)));
    // From the first to the last, over the parts of the first.
    desk.send(Msg::Unpick);
    desk.send(Msg::Check { line: 0, shift: false });
    desk.send(Msg::Check { line: 3, shift: true });
    assert_eq!(desk.control.picked().ids(), Some(vec![id("Opis badania"), id("Triage")]));
    // A part does nothing by itself, and nothing floats over the rows.
    desk.send(Msg::Check { line: 1, shift: false });
    assert_eq!((picked(&desk), desk.paper.having("tv-float").len()), ((2, 2), 0));
    desk.send(Msg::Sized { width: 360.0, height: 600.0 });
    assert_eq!((desk.paper.having("tv-pick").len(), desk.paper.having("is-part").len()), (4, 2));
}

// ---- rights -------------------------------------------------------------------

/// Two parts; `Lekarze` take what is not set from `Wszyscy`, `Nowak` from
/// `Lekarze` first. Nobody may change `Admin`.
fn rights(width: f64) -> Desk<Grid> {
    let mut memory = Memory::new(vec![Field::new("who", "Kto", FieldKind::Text).fixed(), Field::new("see", "Widzi", FieldKind::Right(Right::Has)), Field::new("add", "Dodaje", FieldKind::Right(Right::Has))]).tree();
    let set = |right: &str| if right.is_empty() { Value::Missing } else { Value::Text(right.into()) };
    let id = |name: &str| Id::Text(name.into());
    for part in ["Grupy", "Osoby"] {
        memory.push(id(part), vec![Value::Text(part.into()), Value::Missing, Value::Missing]);
    }
    for (part, name, see, add, above) in [("Grupy", "Wszyscy", "allow", "deny", &[][..]), ("Grupy", "Lekarze", "", "allow", &["Wszyscy"][..]), ("Osoby", "Nowak", "", "", &["Lekarze", "Wszyscy"][..]), ("Osoby", "Admin", "allow", "allow", &[][..])] {
        memory.push_under(&id(part), id(name), vec![Value::Text(name.into()), set(see), set(add)]);
        memory.inherits(&id(name), &above.iter().map(|name| id(name)).collect::<Vec<_>>());
    }
    memory.fix(&id("Admin"));
    let columns = vec![Column::new("who", 200.0).role(Role::Title), Column::new("see", 100.0), Column::new("add", 100.0)];
    let options = Options { on_phone: Some(View::List), edit: true, press_edits: true, sections: true, ..Options::default() };
    let mut desk = Desk::new(Grid::new(Rc::new(memory), columns, options, Locale::new("pl")));
    desk.send(Msg::Sized { width, height: 600.0 });
    desk
}

/// The signs of the rights in the order they are read, e.g. `ma`, `nie ma (z: Wszyscy)`.
fn signs(desk: &Desk<Grid>) -> Vec<String> {
    let legend = desk.paper.having("tv-signs")[0];
    desk.paper.having("tv-right").into_iter().filter(|id| !within(desk, *id, legend)).map(|id| desk.paper.attr(id, "title").to_owned()).collect()
}

#[test]
fn a_right_that_is_not_set_says_where_it_comes_from() {
    let desk = rights(1000.0);
    assert_eq!(desk.words("tv-section"), ["Grupy", "Osoby"]);
    assert_eq!(signs(&desk), ["ma", "nie ma", "ma (z: Wszyscy)", "ma", "ma (z: Wszyscy)", "ma (z: Lekarze)", "ma", "ma"]);
}

#[test]
fn a_change_reaches_everyone_who_takes_it_from_there() {
    let mut desk = rights(1000.0);
    // One press on the sign opens what it can be.
    let cells = desk.paper.having("is-middle").into_iter().filter(|id| desk.paper.has(*id, "tv-td")).collect::<Vec<_>>();
    desk.press(cells[3]);
    assert_eq!(desk.words("tv-item"), ["ma", "nie ma", "Dziedziczy"]);
    desk.press(desk.paper.having("tv-item")[1]);
    assert_eq!(signs(&desk), ["ma", "nie ma", "ma (z: Wszyscy)", "nie ma", "ma (z: Wszyscy)", "nie ma (z: Lekarze)", "ma", "ma"]);
    // Back to what comes from above.
    let cells = desk.paper.having("is-middle").into_iter().filter(|id| desk.paper.has(*id, "tv-td")).collect::<Vec<_>>();
    desk.press(cells[3]);
    desk.press(desk.paper.having("tv-item")[2]);
    assert_eq!(signs(&desk)[3], "nie ma (z: Wszyscy)");
}

#[test]
fn a_locked_row_and_the_name_of_a_part_open_nothing() {
    let mut desk = rights(1000.0);
    let cells = desk.paper.having("is-middle").into_iter().filter(|id| desk.paper.has(*id, "tv-td")).collect::<Vec<_>>();
    assert_eq!(desk.paper.having("tv-lock").len(), 1);
    desk.event(cells[6], On::Press, Event::default());
    assert!(desk.paper.having("tv-pop").is_empty());
}

#[test]
fn on_a_phone_the_rights_of_a_row_are_changed_in_its_window() {
    let mut desk = rights(360.0);
    assert_eq!(desk.words("tv-quiet"), ["1 z 2", "2 z 2", "2 z 2", "2 z 2"]);
    // The names of parts are lower than the rows and take no room from them.
    let places: Vec<f64> = desk.paper.having("tv-card").into_iter().map(|id| desk.paper.place(id, "y")).collect();
    assert_eq!(places, [0.0, 38.0, 100.0, 162.0, 200.0, 262.0]);
    let row = desk.says("tv-card", "Nowak");
    desk.press(row);
    assert_eq!(desk.words("tv-window__title"), ["Nowak"]);
    desk.press(desk.paper.having("tv-select")[0]);
    desk.press(desk.paper.having("tv-item")[1]);
    let save = desk.says("tv-btn", "Zapisz");
    desk.press(save);
    assert!(desk.paper.having("tv-window").is_empty());
    assert_eq!(desk.words("tv-quiet"), ["1 z 2", "2 z 2", "1 z 2", "2 z 2"]);
}

#[test]
fn a_list_gives_its_title_room_before_its_facts() {
    let facts = |width: f64| {
        let mut desk = desk_of(patients(3), all_on(), width);
        desk.send(Msg::View(View::List));
        desk.paper.having("tv-fact").len() / 3
    };
    assert_eq!((facts(1100.0), facts(700.0)), (2, 1));
}

/// Steps of a run: what each took and when it began, one under another.
fn steps(whole: Option<f64>, options: Options, width: f64) -> Desk<Grid> {
    let states: Rc<[Choice]> = Rc::from([Choice::new("bad", "błąd", Tone::Bad)]);
    let mut memory = Memory::new(vec![Field::new("name", "Krok", FieldKind::Text), Field::new("state", "Stan", FieldKind::Choice(states)), Field::new("at", "Od", FieldKind::Length), Field::new("took", "Kiedy i jak długo", FieldKind::Length)]).tree();
    let row = |name: &str, state: Option<&str>, at: f64, took: f64| vec![Value::Text(name.into()), state.map_or(Value::Missing, |state| Value::Text(state.into())), Value::Number(at), Value::Number(took)];
    memory.push(Id::Number(1), row("pierwszy", None, 0.0, 1_000.0));
    memory.push(Id::Number(2), row("drugi", Some("bad"), 1_000.0, 3_000.0));
    memory.push_under(&Id::Number(2), Id::Number(3), row("w środku", None, 2_500.0, 1_500.0));
    let columns = vec![Column::new("name", 160.0).role(Role::Title), Column::new("state", 100.0).blank().role(Role::State), Column::new("took", 200.0).look(Look::Span { from: "at".into(), whole })];
    let mut grid = Grid::new(Rc::new(memory), columns, options, Locale::new("pl"));
    grid.feed().open_at_first([Id::Number(2)]);
    let mut desk = Desk::new(grid);
    desk.send(Msg::Sized { width, height: 400.0 });
    desk
}

#[test]
fn a_step_stands_where_it_happened_in_its_top_row_or_in_the_whole() {
    let bars = |desk: &Desk<Grid>| desk.paper.having("tv-span__fill").iter().map(|id| (desk.paper.words_of_place(*id, "--from").to_owned(), desk.paper.words_of_place(*id, "--share").to_owned())).collect::<Vec<_>>();
    let table = || Options { views: vec![View::Table], ..Options::default() };
    let own = steps(None, table(), 900.0);
    let shares = |all: &[(&str, &str)]| all.iter().map(|(from, share)| ((*from).to_owned(), (*share).to_owned())).collect::<Vec<_>>();
    assert_eq!(bars(&own), shares(&[("0.00%", "100.00%"), ("0.00%", "100.00%"), ("50.00%", "50.00%")]));
    assert_eq!(own.paper.having("is-whole").len(), 2);
    let all = steps(Some(4_000.0), table(), 900.0);
    assert_eq!(bars(&all), shares(&[("0.00%", "25.00%"), ("25.00%", "75.00%"), ("62.50%", "37.50%")]));
    assert!(all.paper.having("is-whole").is_empty());
    // A state that is not there says nothing, for this column asked for it.
    assert_eq!(all.words("tv-none"), ["", ""]);
    assert_eq!(all.words("tv-state"), ["błąd"]);
}

#[test]
fn a_row_of_a_tree_says_how_long_without_the_name_of_the_column() {
    let desk = steps(None, Options { on_phone: Some(View::Tree), ..Options::default() }, 360.0);
    assert_eq!(desk.words("tv-quiet"), ["1 s", "3 s", "1,5 s"]);
}

#[test]
fn a_row_chosen_from_outside_is_the_only_one() {
    let mut desk = desk_of(patients(6), Options { select: Select::One, ..all_on() }, 1000.0);
    desk.send(Msg::Press { line: 1, column: None, shift: false, command: false });
    assert_eq!(desk.paper.having("is-picked").len(), 1);
    desk.change(|grid| grid.choose(&Id::Number(4)));
    let chosen: Vec<String> = desk.paper.having("is-picked").into_iter().map(|id| desk.paper.words(id)).collect();
    assert!(chosen.len() == 1 && chosen[0].starts_with("P-004"), "{chosen:?}");
}

#[test]
fn a_press_opens_a_row_where_many_are_chosen_with_boxes() {
    let mut desk = desk_of(patients(6).read_only(), Options { select: Select::Many, ..Options::default() }, 1000.0);
    desk.send(Msg::Press { line: 1, column: Some(0), shift: false, command: false });
    assert_eq!(desk.given.last().map(|(name, _)| *name), Some("open"));
    assert!(desk.paper.having("is-picked").is_empty());
    desk.change(|grid| grid.stands(Some(Id::Number(1))));
    assert_eq!(desk.paper.having("is-told").len(), 1);
    desk.change(|grid| grid.stands(None));
    assert!(desk.paper.having("is-told").is_empty());
}

/// Talks with questions, and in every question steps with calls.
fn deep(source: Memory) -> Memory {
    let mut memory = source;
    let row = |says: String, when: i64| vec![Value::Text(says.into()), Value::Missing, Value::Missing, Value::Time(when)];
    for top in 0..40u64 {
        memory.push(Id::Number(top), row(format!("rozmowa {top}"), NEWEST));
        for inner in 0..5 {
            let own = 100 + top * 10 + inner;
            memory.push_under(&Id::Number(top), Id::Number(own), row(format!("pytanie {top}.{inner}"), NEWEST + 8_000));
            for call in 0..30 {
                memory.push_under(&Id::Number(own), Id::Number(own * 100 + call), row(format!("wywołanie {top}.{inner}.{call}"), NEWEST + 9_000));
            }
        }
    }
    memory
}

#[test]
fn a_row_far_below_is_shown_though_its_branch_was_not_read_yet() {
    let options = Options { views: vec![View::Table], select: Select::One, ..Options::default() };
    let mut desk = desk_of(deep(Memory::new(fields()).tree().read_only()), options, 1000.0);
    assert!(!desk.words("tv-name").iter().any(|name| name == "rozmowa 30"));
    // The last call of the last question of a talk that is off the screen.
    let (top, inner) = (30, 100 + 30 * 10 + 4);
    let id = Id::Number(inner * 100 + 29);
    desk.does(|grid, cx| grid.show([Id::Number(inner), Id::Number(top)], &id, cx));
    assert!(desk.words("tv-name").iter().any(|name| name == "wywołanie 30.4.29"), "{:?}", desk.words("tv-name"));
    assert!(desk.control.picked().has(&id));
    // A grid that comes to the screen with a row in mind begins at it.
    let mut own = Grid::new(Rc::new(deep(Memory::new(fields()).tree().read_only())), columns(), Options { views: vec![View::Table], select: Select::One, ..Options::default() }, Locale::new("pl").now(|| NEWEST));
    own.show_at_first([Id::Number(inner), Id::Number(top)], &id);
    let mut late = Desk::new(own);
    late.send(Msg::Sized { width: 1000.0, height: 36.0 });
    late.send(Msg::Sized { width: 1000.0, height: 34.0 + 10.0 * 36.0 });
    assert!(late.words("tv-name").iter().any(|name| name == "wywołanie 30.4.29"), "{:?}", late.words("tv-name"));
    // Given room for all of its rows it stands at the first of them.
    late.send(Msg::Sized { width: 1000.0, height: 1_000_000.0 });
    assert_eq!(late.control.window.top, 0.0);
    // The one that was meant is not looked for again once another was pressed.
    desk.send(Msg::Press { line: 30, column: Some(0), shift: false, command: false });
    assert!(!desk.control.picked().has(&id) && desk.control.sought.is_empty());
}

#[test]
fn columns_step_aside_from_the_last_and_a_name_goes_over_an_empty_one() {
    let columns = vec![
        Column::new("name", 200.0).grow(1.0).role(Role::Title),
        Column::new("dose", 150.0).blank().aside(),
        Column::new("kind", 120.0).aside(),
        Column::new("when", 130.0).look(Look::When),
    ];
    let source = deep(Memory::new(fields()).tree().read_only());
    let mut desk = Desk::new(Grid::new(Rc::new(source), columns, Options { views: vec![View::Table], ..Options::default() }, Locale::new("pl").now(|| NEWEST)));
    let mut heads = |width: f64| {
        desk.send(Msg::Sized { width, height: 400.0 });
        desk.control.shown().len()
    };
    assert_eq!([1000.0, 660.0].map(&mut heads), [4, 4]);
    assert_eq!(heads(500.0), 3, "the last that may, and not the time");
    let names: Vec<Str> = desk.control.shown().iter().map(|at| desk.control.columns[*at].field.clone()).collect();
    assert_eq!(names.iter().map(|name| &**name).collect::<Vec<_>>(), ["name", "dose", "when"]);
    // The dose is empty, so the name may use its place.
    let cell = desk.paper.having("tv-td").into_iter().find(|cell| !desk.paper.words_of_place(*cell, "--on").is_empty()).expect("a name over the next column");
    assert!(desk.paper.words_of_place(cell, "--on").ends_with("px"));
    // A talk says the day, and what is in it only the hour.
    desk.does(|grid, cx| grid.show([Id::Number(0)], &Id::Number(100), cx));
    let says = desk.words("tv-says-it");
    assert!(says.iter().any(|own| own.starts_with("dziś ")) && says.iter().any(|own| own.len() == 8 && own.ends_with(":08")), "{says:?}");
}
