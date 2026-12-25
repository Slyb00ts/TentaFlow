// =============================================================================
// File: tentaflow-view/src/tests_calendar.rs
// Purpose: Events on their hours, days and weeks: where they stand, how they are
//          carried, pulled and drawn, and what happens when a source refuses.
// =============================================================================

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::calendar::{pack, stack, Beside, Calendar, CalendarMsg, View};
use crate::data::{Answer, Can, Change, Choice, Facets, Field, FieldKind, Id, Memory, Page, Query, Record, Reply, Source, Ticket, Tone, Value};
use crate::node::{Event, On, Phase, Str};
use crate::paper::Desk;
use crate::run::Effect;
use crate::Locale;

/// Thursday, 24 December 2026, noon in Greenwich.
const NOW: i64 = 1_798_113_600_000;
const HOUR: i64 = 3_600_000;
/// The Monday of that week.
const MONDAY: i64 = 20_808;

/// Poland: an hour more, two in summer.
fn warsaw(ms: i64) -> i32 {
    // 29 March and 25 October 2026, one o'clock in Greenwich.
    if (1_774_746_000_000..1_792_890_000_000).contains(&ms) { 120 } else { 60 }
}

fn locale() -> Locale {
    Locale::new("pl").clock(warsaw).now(|| NOW)
}

/// Day of the week from Monday, beginning and end in minutes.
type Row = (i64, i64, i64, &'static str);

fn memory(rows: &[Row]) -> Memory {
    let kinds = vec![Choice::new("meet", "spotkanie", Tone::Data(1)), Choice::new("work", "praca", Tone::Data(5))];
    let mut memory = Memory::new(vec![
        Field::new("title", "Nazwa", FieldKind::Text).required(),
        Field::new("from", "Początek", FieldKind::Time { clock: true }).required(),
        Field::new("to", "Koniec", FieldKind::Time { clock: true }).required(),
        Field::new("kind", "Rodzaj", FieldKind::Choice(kinds.into())),
    ]);
    let locale = locale();
    for (nth, (day, from, to, title)) in rows.iter().enumerate() {
        let at = |minute: i64| Value::Time(locale.moment(MONDAY + day + minute.div_euclid(1440), minute.rem_euclid(1440)));
        memory.push(Id::Number(nth as u64 + 1), vec![Value::Text((*title).into()), at(*from), at(*to), Value::Text("work".into())]);
    }
    memory
}

/// Keeps every question about a change; the test answers it.
struct Slow {
    inner: Memory,
    /// While nothing can be read, the question that waits.
    down: Cell<Option<Ticket>>,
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
        if self.down.get().is_none() {
            return self.inner.load(query, ticket);
        }
        self.down.set(Some(ticket));
        Reply::Later
    }
    fn facets(&self, field: &str, query: &Query, ticket: Ticket) -> Reply<Option<Facets>> {
        self.inner.facets(field, query, ticket)
    }
    fn apply(&self, change: &Change, ticket: Ticket) -> Reply<Result<Vec<Rc<Record>>, Str>> {
        self.asked.borrow_mut().push((ticket, change.clone()));
        Reply::Later
    }
}

fn calendar(source: Rc<dyn Source>, width: f64) -> Desk<Calendar> {
    let mut desk = Desk::new(Calendar::new(source, locale(), "Dyżury", "title", "from", "to").kind("kind"));
    desk.send(CalendarMsg::Sized { width, height: 660.0 });
    desk
}

fn week(rows: &[Row]) -> Desk<Calendar> {
    calendar(Rc::new(memory(rows)), 1300.0)
}

/// What stands in every column of the hours, with what is carried behind.
fn stand(desk: &Desk<Calendar>) -> String {
    let paper = &desk.paper;
    let of = |id: u32| {
        let part = |class: &str| paper.inside(id).into_iter().find(|own| paper.has(*own, class)).map(|own| paper.words(own)).unwrap_or_default();
        format!("{} {}{}", part("tv-block__name"), part("tv-block__hours"), if paper.has(id, "is-away") { "*" } else { "" })
    };
    paper.having("tv-hours__col").into_iter().map(|col| paper.inside(col).into_iter().filter(|id| paper.has(*id, "tv-block")).map(of).collect::<Vec<_>>().join(", ")).collect::<Vec<_>>().join("|")
}

/// The hours of what is over the columns now.
fn held(desk: &Desk<Calendar>) -> String {
    let over = desk.paper.having("is-over").into_iter().find(|id| desk.paper.has(*id, "tv-block")).expect("something is carried");
    let hours = desk.paper.inside(over).into_iter().find(|id| desk.paper.has(*id, "tv-roll")).expect("with its hours");
    desk.paper.attr(hours, "aria-label").to_owned()
}

fn bars(desk: &Desk<Calendar>) -> Vec<String> {
    desk.paper.having("tv-event").into_iter().map(|id| format!("{} {}+{}/{}", desk.paper.words(id), desk.paper.place(id, "--col"), desk.paper.place(id, "--span"), desk.paper.place(id, "--line"))).collect()
}

/// Pixels of an hour in a wide calendar.
const HIGH: f64 = 46.0;

fn take(desk: &mut Desk<Calendar>, class: &str, title: &str, in_y: f64) -> u32 {
    let own = desk.says(class, title);
    desk.event(own, On::Drag, Event { phase: Phase::Start, x: 300.0, y: 200.0, in_x: 20.0, in_y, width: 180.0, height: 44.0, ..Event::default() });
    own
}

/// Over a day of the week at an hour.
fn over(desk: &mut Desk<Calendar>, day: usize, hour: f64) {
    let col = desk.paper.having("tv-hours__col")[day];
    desk.event(col, On::Over, Event { phase: Phase::Move, in_y: hour * HIGH, height: 24.0 * HIGH, ..Event::default() });
}

fn over_day(desk: &mut Desk<Calendar>, class: &str, nth: usize) {
    let day = desk.paper.having(class)[nth];
    desk.event(day, On::Over, Event { phase: Phase::Move, ..Event::default() });
}

fn let_go(desk: &mut Desk<Calendar>, own: u32) {
    desk.event(own, On::Drag, Event { phase: Phase::End, ..Event::default() });
}

#[test]
fn what_meets_stands_beside_and_takes_the_room_nobody_needs() {
    let at = |at, of, wide| Beside { at, of, wide };
    assert_eq!(pack(&[(0, 60), (60, 120)]), [at(0, 1, 1), at(0, 1, 1)], "one after another do not meet");
    assert_eq!(pack(&[(0, 90), (30, 60), (60, 120)]), [at(0, 2, 1), at(1, 2, 1), at(1, 2, 1)], "the place of what ended is free");
    assert_eq!(pack(&[(0, 120), (0, 30), (10, 40), (60, 90)]), [at(0, 3, 1), at(1, 3, 1), at(2, 3, 1), at(1, 3, 2)], "wider, when nothing is beside it");
    assert_eq!(stack(&[(0, 2), (0, 0), (1, 1), (3, 5)]), [0, 1, 1, 0]);
}

#[test]
fn a_week_has_the_hours_in_their_days_and_whole_days_above() {
    let desk = week(&[(0, 540, 585, "Odprawa"), (3, 600, 720, "Opis"), (2, 1380, 1500, "Noc"), (0, 0, 3 * 1440, "Przegląd"), (3, 0, 9 * 1440, "Dyżur"), (9, 600, 660, "Potem")]);
    assert_eq!(stand(&desk), "Odprawa 9:00–9:45||Noc 23:00–1:00|Noc 23:00–1:00, Opis 10:00–12:00|||");
    assert_eq!(bars(&desk), ["Przegląd 1+3/1", "Dyżur 4+4/1"]);
    let block = desk.says("tv-block", "Odprawa");
    assert_eq!((desk.paper.words_of_place(block, "--top"), desk.paper.words_of_place(block, "--high")), ("414px", "33px"));
    assert_eq!(desk.paper.attr(block, "aria-label"), "Odprawa, poniedziałek, 21 grudnia, 9:00–9:45");
    let going = desk.says("tv-event", "Dyżur");
    assert!(desk.paper.has(going, "is-going-on") && !desk.paper.has(going, "is-from-before"));
    assert_eq!((desk.words("tv-cal__name"), desk.words("tv-cal__week")), (vec!["21–27 grudnia 2026".into()], vec!["tydzień 52".into()]));
    assert_eq!(desk.words("tv-hours__now"), ["13:00"], "by the clock of the person");
    assert!(!desk.words("tv-hours__label").contains(&"13:00".to_owned()), "the hour under it gives way");
}

#[test]
fn an_event_is_carried_to_another_hour_and_day() {
    let source = Rc::new(memory(&[(3, 840, 900, "Raport")]));
    let mut desk = calendar(source.clone(), 1300.0);
    let own = take(&mut desk, "tv-block", "Raport", 0.5 * HIGH);
    assert_eq!(stand(&desk), "|||Raport 14:00–15:00*|||", "its place is seen until it is let go");
    over(&mut desk, 4, 16.6);
    assert_eq!(held(&desk), "16:00–17:00", "taken in the middle, it hangs by the middle");
    over(&mut desk, 4, 16.8);
    assert_eq!(held(&desk), "16:15–17:15");
    let_go(&mut desk, own);
    assert_eq!(stand(&desk), "||||Raport 16:15–17:15||");
    assert_eq!(desk.told, ["changed"]);
    assert_eq!(stand(&calendar(source, 1300.0)), "||||Raport 16:15–17:15||", "the source has it too");
}

#[test]
fn put_down_where_it_was_nothing_is_asked() {
    let mut desk = week(&[(3, 840, 900, "Raport")]);
    let own = take(&mut desk, "tv-block", "Raport", 10.0);
    over(&mut desk, 5, 9.0);
    let col = desk.paper.having("tv-hours__col")[5];
    desk.event(col, On::Over, Event { phase: Phase::Cancel, ..Event::default() });
    assert_eq!(held(&desk), "14:00–15:00", "over nothing it goes home");
    let_go(&mut desk, own);
    let own = take(&mut desk, "tv-block", "Raport", 10.0);
    over(&mut desk, 5, 9.0);
    desk.event(own, On::Drag, Event { phase: Phase::Cancel, ..Event::default() });
    assert_eq!(stand(&desk), "|||Raport 14:00–15:00|||");
    assert!(desk.told.is_empty());
}

#[test]
fn hours_become_a_whole_day_and_back() {
    let mut desk = week(&[(3, 840, 900, "Raport")]);
    let own = take(&mut desk, "tv-block", "Raport", 10.0);
    over_day(&mut desk, "tv-hours__free", 5);
    assert_eq!(desk.paper.having("tv-carried").len(), 1, "it hangs on the pointer");
    assert!(desk.paper.has(desk.paper.having("tv-hours__free")[5], "is-over"));
    let_go(&mut desk, own);
    assert_eq!((stand(&desk).as_str(), bars(&desk)), ("||||||", vec!["Raport 6+1/1".to_owned()]));
    let own = take(&mut desk, "tv-event", "Raport", 10.0);
    over(&mut desk, 1, 9.5);
    assert_eq!(held(&desk), "9:00–10:00", "an hour of the day it is put into");
    let_go(&mut desk, own);
    assert_eq!(stand(&desk), "|Raport 9:00–10:00|||||");
}

#[test]
fn days_go_by_as_many_as_the_hand_went() {
    let mut desk = week(&[(0, 0, 3 * 1440, "Przegląd")]);
    let own = take(&mut desk, "tv-event", "Przegląd", 10.0);
    // Taken on its last day.
    over_day(&mut desk, "tv-hours__free", 2);
    over_day(&mut desk, "tv-hours__free", 4);
    let lit: Vec<bool> = desk.paper.having("tv-hours__free").into_iter().map(|id| desk.paper.has(id, "is-over")).collect();
    assert_eq!(lit, [false, false, true, true, true, false, false]);
    let_go(&mut desk, own);
    assert_eq!(bars(&desk), ["Przegląd 3+3/1"]);
}

#[test]
fn a_pulled_end_makes_it_longer_and_never_nothing() {
    let mut desk = week(&[(3, 840, 900, "Raport")]);
    let end = desk.paper.having("tv-block__end")[0];
    desk.event(end, On::Drag, Event { phase: Phase::Start, ..Event::default() });
    over(&mut desk, 3, 17.4);
    assert_eq!(held(&desk), "14:00–17:30");
    over(&mut desk, 3, 9.0);
    assert_eq!(held(&desk), "14:00–14:15");
    over(&mut desk, 5, 24.0);
    assert_eq!(held(&desk), "14:00–0:00", "it stays in its day");
    over(&mut desk, 3, 16.0);
    let_go(&mut desk, end);
    assert_eq!(stand(&desk), "|||Raport 14:00–16:00|||");
}

#[test]
fn free_hours_are_drawn_named_and_saved() {
    let source = Rc::new(memory(&[]));
    let mut desk = calendar(source.clone(), 1300.0);
    let col = desk.paper.having("tv-hours__col")[1];
    desk.event(col, On::Drag, Event { phase: Phase::Start, in_y: 10.0 * HIGH + 4.0, dy: 4.0, height: 24.0 * HIGH, ..Event::default() });
    over(&mut desk, 1, 11.6);
    assert_eq!(held(&desk), "10:00–11:30");
    over(&mut desk, 1, 8.0);
    assert_eq!(held(&desk), "8:00–10:00", "upwards as well");
    let_go(&mut desk, col);
    assert_eq!(desk.words("tv-cal__when"), ["wtorek, 22 grudnia, 8:00–10:00"]);
    let save = desk.says("tv-btn", "Zapisz");
    assert!(desk.paper.has_attr(save, "disabled"), "without a name there is nothing to save");
    let name = desk.paper.having("tv-cal__field")[0];
    desk.type_in(name, "Szkolenie");
    let kind = desk.says("tv-cal__kind", "spotkanie");
    desk.press(kind);
    desk.press(save);
    assert_eq!(stand(&desk), "|Szkolenie 8:00–10:00|||||");
    assert!(desk.paper.having("tv-cal__pop").is_empty());
    let block = desk.says("tv-block", "Szkolenie");
    assert_eq!(desk.paper.attr(block, "data-tone"), "data-1");
    assert_eq!(stand(&calendar(source, 1300.0)), "|Szkolenie 8:00–10:00|||||");
}

#[test]
fn a_press_that_shuts_a_window_does_not_begin_another() {
    let mut desk = week(&[(3, 840, 900, "Raport")]);
    let own = desk.says("tv-block", "Raport");
    desk.press(own);
    assert_eq!(desk.paper.having("tv-cal__pop").len(), 1);
    let empty = |desk: &mut Desk<Calendar>| {
        let col = desk.paper.having("tv-hours__col")[6];
        desk.event(col, On::Press, Event { own: true, in_y: 9.7 * HIGH, height: 24.0 * HIGH, ..Event::default() });
    };
    desk.send(CalendarMsg::Close);
    empty(&mut desk);
    assert!(desk.paper.having("tv-cal__pop").is_empty());
    empty(&mut desk);
    assert_eq!(desk.words("tv-cal__when"), ["niedziela, 27 grudnia, 9:30–10:30"]);
}

#[test]
fn what_the_source_refuses_goes_back_with_a_reason() {
    let source = Rc::new(Slow { inner: memory(&[(3, 840, 900, "Raport")]), down: Cell::default(), asked: RefCell::default() });
    let mut desk = calendar(source.clone(), 1300.0);
    let own = take(&mut desk, "tv-block", "Raport", 0.0);
    over(&mut desk, 3, 3.0);
    let_go(&mut desk, own);
    assert_eq!(stand(&desk), "|||Raport 3:00–4:00|||", "there at once");
    let (ticket, change) = source.asked.borrow_mut().pop().expect("one question about both ends");
    let Change::Edit { values, .. } = change else { panic!("{change:?}") };
    assert_eq!(values.iter().map(|(field, _)| &**field).collect::<Vec<_>>(), ["from", "to"]);
    desk.send(CalendarMsg::Data(ticket, Answer::Refused("Pracownia jest zajęta.".into())));
    assert_eq!(stand(&desk), "|||Raport 14:00–15:00|||");
    assert_eq!(desk.news, ["Wydarzenie wróciło na miejsce".into()] as [Str; 1]);
}

#[test]
fn days_that_cannot_be_read_do_not_look_free() {
    let source = Rc::new(Slow { inner: memory(&[(3, 840, 900, "Raport")]), down: Cell::new(Some(Ticket(0))), asked: RefCell::default() });
    let mut desk = calendar(source.clone(), 1300.0);
    let asked = source.down.get().expect("a question");
    desk.send(CalendarMsg::Data(asked, Answer::Refused("Serwer nie odpowiada.".into())));
    assert_eq!(desk.words("tv-float__says"), ["Nie udało się wczytać"]);
    source.down.set(None);
    desk.press(desk.says("tv-btn", "Spróbuj ponownie"));
    assert_eq!(stand(&desk), "|||Raport 14:00–15:00|||");
    assert!(desk.words("tv-float__says").is_empty());
}

#[test]
fn a_removed_event_can_come_back() {
    let mut desk = week(&[(3, 840, 900, "Raport")]);
    desk.send(CalendarMsg::Remove(Id::Number(1)));
    assert_eq!(stand(&desk), "||||||");
    assert_eq!(desk.news, ["Usunięto Raport".into()] as [Str; 1]);
    desk.send(CalendarMsg::Restore(Id::Number(1)));
    assert_eq!(stand(&desk), "|||Raport 14:00–15:00|||");
}

#[test]
fn the_keyboard_carries_it_and_says_where_it_is() {
    let mut desk = week(&[(3, 840, 900, "Raport")]);
    let key = |desk: &mut Desk<Calendar>, name: &str, shift: bool| {
        let own = desk.says("tv-block", "Raport");
        desk.event(own, On::Key, Event { text: name.into(), shift, ..Event::default() });
    };
    key(&mut desk, " ", false);
    for (name, shift) in [("ArrowRight", false), ("ArrowUp", false), ("ArrowDown", true), ("ArrowDown", true)] {
        key(&mut desk, name, shift);
    }
    assert_eq!(desk.words("tv-aloud"), ["Raport: piątek, 25 grudnia, 13:45–15:15"]);
    key(&mut desk, "Escape", false);
    assert_eq!(stand(&desk), "|||Raport 14:00–15:00|||");
    key(&mut desk, " ", false);
    key(&mut desk, "ArrowLeft", false);
    key(&mut desk, "Enter", false);
    assert_eq!(stand(&desk), "||Raport 14:00–15:00||||");
    for _ in 0..4 {
        key(&mut desk, " ", false);
        key(&mut desk, "ArrowLeft", false);
        key(&mut desk, " ", false);
    }
    assert_eq!(stand(&desk), "Raport 14:00–15:00||||||", "it does not leave the days that are seen");
}

#[test]
fn on_the_day_the_clocks_change_the_clock_counts() {
    // Sunday, 25 October 2026: at three it is two again.
    let sunday = 20_751;
    let locale = locale();
    let mut memory = memory(&[]);
    memory.push(Id::Number(9), vec![Value::Text("Raport".into()), Value::Time(locale.moment(sunday - 1, 600)), Value::Time(locale.moment(sunday - 1, 660)), Value::Missing]);
    let mut desk = calendar(Rc::new(memory), 1300.0);
    desk.send(CalendarMsg::Day { day: sunday, open: false });
    let own = take(&mut desk, "tv-block", "Raport", 0.0);
    over(&mut desk, 6, 10.0);
    let_go(&mut desk, own);
    assert_eq!(stand(&desk), "||||||Raport 10:00–11:00");
    assert_eq!(locale.midnight(sunday + 1) - locale.midnight(sunday), 25 * HOUR);
    assert_eq!((locale.week_of(20_819), locale.week_of(20_821)), (53, 53), "the first days of 2027 end the last week");
    assert_eq!(locale.week_of(20_822), 1);
}

#[test]
fn a_month_shows_what_fits_and_says_how_much_does_not() {
    let rows = [(0, 0, 3 * 1440, "Przegląd"), (1, 540, 600, "a"), (1, 600, 660, "b"), (1, 660, 720, "c"), (4, 480, 540, "Rada")];
    let mut desk = week(&rows);
    desk.send(CalendarMsg::Look(View::Month));
    assert_eq!(bars(&desk), ["Przegląd 1+3/1", "9:00 a 2+1/2", "8:00 Rada 5+1/1"]);
    assert_eq!(desk.words("tv-month__more"), ["+2"]);
    let own = take(&mut desk, "tv-event", "Rada", 0.0);
    // The fourth week begins with the twenty-first.
    over_day(&mut desk, "tv-month__cell", 25);
    over_day(&mut desk, "tv-month__cell", 17);
    let_go(&mut desk, own);
    assert_eq!(bars(&desk)[0], "8:00 Rada 4+1/1", "another day at the same hour");
    let more = desk.paper.having("tv-month__more")[0];
    desk.press(more);
    assert_eq!(desk.words("tv-cal__name"), ["wtorek, 22 grudnia 2026"]);
}

#[test]
fn a_phone_has_one_day_the_week_above_and_a_list_under_the_month() {
    let mut desk = calendar(Rc::new(memory(&[(3, 840, 900, "Raport"), (1, 600, 660, "Odprawa")])), 360.0);
    assert_eq!((desk.words("tv-cal__name"), stand(&desk).as_str()), (vec!["24 grudnia".to_owned()], "Raport 14:00–15:00"));
    let busy = desk.paper.having("tv-strip__dot").into_iter().map(|id| desk.paper.has(id, "is-busy")).collect::<Vec<_>>();
    assert_eq!(busy, [false, true, false, true, false, false, false]);
    let tuesday = desk.paper.having("tv-strip__day")[1];
    desk.press(tuesday);
    assert_eq!(stand(&desk), "Odprawa 10:00–11:00");
    desk.send(CalendarMsg::Look(View::Week));
    assert_eq!(desk.words("tv-cal__name"), ["22–24 grudnia"]);
    desk.send(CalendarMsg::Turn(1));
    assert_eq!(desk.words("tv-cal__name"), ["25–27 grudnia"]);
    desk.send(CalendarMsg::Look(View::Month));
    let day = desk.says("tv-month__cell", "24");
    desk.press(day);
    assert_eq!(desk.words("tv-cal__what"), ["Raport"]);
    assert!(desk.paper.having("tv-event").is_empty());
}

#[test]
fn a_list_begins_with_today() {
    let mut desk = week(&[(-3, 540, 600, "dawno"), (0, 0, 9 * 1440, "Dyżur"), (4, 600, 660, "jutro")]);
    let mut cx = crate::Cx::default();
    crate::Control::update(&mut desk.control, CalendarMsg::Look(View::List), &mut cx);
    assert!(cx.effects.iter().any(|effect| matches!(effect, Effect::Begin { with, .. } if *with == crate::node::Key::from(format!("list/{}", MONDAY + 3)))));
    desk.send(CalendarMsg::Today);
    assert_eq!(desk.paper.having("tv-cal__day").len(), 10, "a long one stands on each of its days");
    let line = desk.says("tv-cal__line", "jutro");
    assert!(!desk.paper.has_attr(line, "lifts"), "a list has nowhere to carry it");
}
