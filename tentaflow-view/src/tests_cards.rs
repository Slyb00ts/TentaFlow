// =============================================================================
// File: tentaflow-view/src/tests_cards.rs
// Purpose: Numbers, history, alarms, choosing a person and waiting places, read
//          and used through what stands on the screen.
// =============================================================================

use crate::busy::{bones, steps, Bones, Doing, Load};
use crate::cards::{alarms, history, rolling, Alarm, Figure, Past, Way};
use crate::data::{Field, FieldKind, Tone, Value};
use crate::node::{Event, On, Str};
use crate::paper::{Desk, Paper};
use crate::people::{People, PeopleMsg, Sort, Who};
use crate::{Live, Locale, Node};

const NOW: i64 = 1_798_113_600_000;

fn locale() -> Locale {
    Locale::new("pl").now(|| NOW)
}

fn paper<M: 'static>(node: Node<M>) -> Paper {
    let mut paper = Paper::default();
    Live::default().show(node, &mut paper);
    paper
}

/// The value of a tile as a person reads it: big numbers in brackets.
fn read(figure: Figure) -> String {
    let paper = paper::<()>(figure.node());
    let row = paper.having("tv-figure__value")[0];
    paper
        .inside(row)
        .into_iter()
        .filter_map(|id| if paper.has(id, "tv-figure__big") { Some(format!("[{}]", paper.attr(paper.inside(id)[1], "aria-label"))) } else if paper.has(id, "tv-figure__unit") { Some(paper.words(id)) } else { None })
        .collect::<Vec<_>>()
        .join(" ")
        .replace('\u{a0}', " ")
}

fn number(decimals: u8, unit: &str) -> Field {
    Field::new("n", "Liczba", FieldKind::Number { decimals, unit: unit.into() })
}

#[test]
fn the_number_is_big_and_its_unit_is_not() {
    let l = locale();
    let says = |field: &Field, value: f64| read(Figure::of(&l, field, &Value::Number(value)));
    assert_eq!(says(&number(0, "wiersz|wiersze|wierszy"), 1284.0), "[1284] wiersze");
    assert_eq!(says(&number(0, "wiersz|wiersze|wierszy"), 41_208.0), "[41 208] wierszy");
    assert_eq!(says(&number(0, "badań"), 12_400_000.0), "[12,4] mln badań");
    assert_eq!(says(&number(1, "mGy"), -0.5), "[\u{2212}0,5] mGy");
    assert_eq!(says(&Field::new("b", "Miejsce", FieldKind::Bytes), 7.1e12), "[7,1] TB");
    assert_eq!(says(&Field::new("t", "Czas", FieldKind::Length), 4_800_000.0), "[1] h [20] min");
    assert_eq!(read(Figure::of(&l, &number(0, ""), &Value::Missing)), "brak");
    // Only the first number of a sentence is what the tile is about.
    assert_eq!(read(Figure::new("Zajęte", "7,1 TB z 10")), "[7,1] TB z 10");
}

#[test]
fn a_number_turns_to_the_next_one_digit_by_digit() {
    let mut paper = Paper::default();
    let mut live = Live::default();
    live.show(rolling::<()>("98"), &mut paper);
    let before = paper.having("tv-roll__strip");
    live.show(rolling::<()>("104"), &mut paper);
    let after = paper.having("tv-roll__strip");
    let digits: Vec<f64> = after.iter().map(|id| paper.place(*id, "--digit")).collect();
    assert_eq!(digits, [1.0, 0.0, 4.0]);
    // The ones and the tens are the same strips, so they turn; the hundreds came.
    assert_eq!(after[1..], before[..]);
}

#[test]
fn a_change_says_where_it_went_and_if_that_is_good() {
    let paper = paper::<()>(Figure::new("Błędy", "3").went(Way::Up, Tone::Bad, "2 więcej niż wczoraj").alarm(true).node());
    let says = paper.having("tv-figure__says")[0];
    assert_eq!((paper.attr(says, "data-tone"), paper.words(says).trim()), ("bad", "2 więcej niż wczoraj"));
    assert_eq!(paper.having("tv-dot").len(), 1);
}

#[test]
fn history_and_alarms_say_when_where_and_how_often() {
    let l = locale();
    let past = [Past::new("a", Tone::Good, "Dodanie wierszy", NOW - 60_000, "Anna Kowalska"), Past::new("b", Tone::Plain, "Utworzenie", NOW - 86_400_000, "")];
    let paper = paper::<()>(history(&l, &past));
    let when: Vec<String> = paper.having("tv-past__when").into_iter().map(|id| paper.words(id).trim().to_owned()).collect();
    assert_eq!(when, ["dziś 11:59 · Anna Kowalska", "wczoraj 12:00"]);

    let all = [Alarm::new("pacs", Tone::Bad, "Brak połączenia", "serwer-2", NOW).many(4)];
    let node = alarms(&l, &all, |id| ("open", id), |id| ("seen", id));
    let mut paper = Paper::default();
    let mut live = Live::default();
    live.show(node, &mut paper);
    assert_eq!(paper.words(paper.having("tv-notice__says")[0]).trim().replace('\u{a0}', " "), "serwer-2 · dziś 12:00 · 4 razy");
    let told: Vec<(&str, Str)> = paper.having("tv-btn").into_iter().filter_map(|id| live.answer(id, On::Press, Event::default())).collect();
    assert_eq!(told, [("open", "pacs".into()), ("seen", "pacs".into())]);
    live.show(alarms(&l, &[], |id| ("open", id), |id| ("seen", id)), &mut paper);
    assert!(paper.having("tv-notice").is_empty() && paper.having("tv-alarms__none").len() == 1);
}

fn everybody() -> Vec<Who> {
    vec![
        Who::new("bot", "Agent opisów", "model").sort(Sort::Agent),
        Who::new("ak", "Anna Kowalska", "Zespół danych").load(0.7),
        Who::new("ew", "Ewa Wiśniewska", "Onkologia").load(1.3).away(NOW + 9 * 86_400_000),
        Who::new("tomo", "Pracownia tomografii", "12 osób").sort(Sort::Group),
    ]
}

fn chosen(desk: &Desk<People>) -> Vec<&str> {
    desk.control.chosen().iter().map(|who| &*who.id).collect()
}

#[test]
fn one_person_is_chosen_from_the_list_under_the_field() {
    let mut desk = Desk::new(People::new("Właściciel", everybody(), locale()));
    assert!(desk.words("tv-who").is_empty());
    desk.press(desk.paper.having("tv-people__open")[0]);
    // People before groups before agents, whatever order they came in.
    assert_eq!(desk.words("tv-who__name"), ["Anna Kowalska", "Ewa Wiśniewska", "Pracownia tomografii", "Agent opisów"]);
    assert_eq!(desk.words("tv-count"), ["70%", "130%"]);
    assert_eq!(desk.words("tv-tag"), ["nieobecność do 2 sty"]);
    desk.press(desk.says("tv-who", "Ewa Wiśniewska"));
    assert_eq!(chosen(&desk), ["ew"]);
    // The list is closed and the field shows who it is.
    assert!(desk.words("tv-who").is_empty() && desk.words("tv-chip")[0].contains("Ewa Wiśniewska"));
    desk.press(desk.paper.having("tv-people__open")[0]);
    desk.press(desk.says("tv-who", "Anna Kowalska"));
    assert_eq!(chosen(&desk), ["ak"]);
}

#[test]
fn a_team_is_chosen_with_the_keyboard() {
    let mut desk = Desk::new(People::new("Zespół", everybody(), locale()).many());
    desk.press(desk.paper.having("tv-people__open")[0]);
    let search = |desk: &Desk<People>| desk.paper.having("tv-field__input")[0];
    desk.type_in(search(&desk), "wisniew");
    assert_eq!(desk.words("tv-who__name"), ["Ewa Wiśniewska"]);
    let key = |desk: &mut Desk<People>, name: &str| {
        let at = search(desk);
        desk.event(at, On::Key, Event { text: name.into(), ..Event::default() });
    };
    key(&mut desk, "Enter");
    desk.type_in(search(&desk), "");
    key(&mut desk, "ArrowUp");
    key(&mut desk, "Enter");
    assert_eq!(chosen(&desk), ["ew", "bot"]);
    // It stays open for the next one, and a press on the chosen one takes it off.
    desk.press(desk.says("tv-who", "Ewa Wiśniewska"));
    assert_eq!(chosen(&desk), ["bot"]);
    desk.type_in(search(&desk), "nikt taki");
    assert_eq!(desk.words("tv-pop__none"), ["Nic nie pasuje do „nikt taki”"]);
    desk.send(PeopleMsg::Close);
    assert_eq!(chosen(&desk), ["bot"]);
}

#[test]
fn a_place_shows_grey_shapes_then_what_came_or_why_not() {
    let l = locale();
    let show = |load: &Load<u32>| {
        let mut paper = Paper::default();
        let mut live = Live::default();
        live.show(load.view(&l, Bones::Rows(3), "again", |many| crate::node::text("answer", many.to_string())), &mut paper);
        let again = paper.having("tv-btn").first().and_then(|id| live.answer(*id, On::Press, Event::default()));
        (paper.having("tv-bones__row").len(), paper.having("answer").len(), again)
    };
    assert_eq!(show(&Load::Waits), (3, 0, None));
    assert_eq!(show(&Load::Here(7)), (0, 1, None));
    assert_eq!(show(&Load::Wrong("Serwer nie odpowiada".into())), (0, 0, Some("again")));
}

#[test]
fn a_shape_is_the_same_every_time_it_is_drawn() {
    let l = locale();
    for shape in [Bones::Words(4), Bones::Rows(4), Bones::People(3), Bones::Figures(3), Bones::Chart] {
        assert_eq!(paper::<()>(bones(&l, shape)).write(), paper::<()>(bones(&l, shape)).write());
    }
}

#[test]
fn a_work_is_never_said_to_be_done_before_it_is() {
    let says = |share: f64| {
        let paper = paper::<()>(Doing::new("Kopia", Some(share)).node());
        paper.words(paper.having("tv-doing__share")[0]).trim().to_owned()
    };
    assert_eq!([says(0.0), says(0.996), says(1.0), says(1.2)], ["0%", "99%", "100%", "100%"]);
    let endless = paper::<()>(Doing::new("Szukanie", None).node());
    assert!(endless.having("tv-doing__share").is_empty() && !endless.has_attr(endless.having("tv-progress")[0], "aria-valuenow"));
}

#[test]
fn only_a_step_that_is_done_opens() {
    let mut paper = Paper::default();
    let mut live = Live::default();
    live.show(steps(&locale(), ["Adres", "Dostęp", "Próba"].map(Str::from), 1, Some), &mut paper);
    let told: Vec<Option<usize>> = paper.having("tv-step").into_iter().map(|id| live.answer(id, On::Press, Event::default())).collect();
    assert_eq!(told, [Some(0), None, None]);
    assert_eq!(paper.words(paper.having("tv-steps__says")[0]).trim(), "Krok 2 z 3");
}
