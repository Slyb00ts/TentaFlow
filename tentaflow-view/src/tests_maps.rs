// =============================================================================
// File: tentaflow-view/src/tests_maps.rs
// Purpose: A place that is moved and made larger, and what stands on it: the map of
//          relations, and the chart of an organisation.
// =============================================================================

use std::rc::Rc;

use crate::node::{Event, On, Phase, Str};
use crate::org::{Act, Org, OrgMsg, Post, Team};
use crate::paper::Desk;
use crate::plane::{Area, Plane, PlaneMsg};
use crate::relations::{Relations, RelationsMsg, Shape, Sort, Thing, Tie};
use crate::{Locale, Tone};

fn near(a: (f64, f64), b: (f64, f64)) -> bool {
    (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01
}

fn turn(grow: f64, x: f64, y: f64) -> PlaneMsg {
    PlaneMsg::Turn { grow, dx: 0.0, dy: 0.0, x, y }
}

// ---- the place ------------------------------------------------------------------

fn plane() -> Plane {
    let mut plane = Plane::new(0.5, 1.0);
    plane.lay(Area::new(0.0, 0.0, 1000.0, 400.0), None);
    plane.update(PlaneMsg::Sized(800.0, 600.0));
    plane
}

#[test]
fn all_of_it_is_seen_at_first() {
    let plane = plane();
    assert!(plane.is_whole() && plane.zoom() < 0.8 && plane.zoom() > 0.7, "{}", plane.zoom());
    assert!(near(plane.over(500.0, 200.0), (400.0, 300.0)), "in the middle");
    let mut small = Plane::new(0.5, 1.0);
    small.lay(Area::new(0.0, 0.0, 40.0, 40.0), None);
    small.update(PlaneMsg::Sized(800.0, 600.0));
    assert_eq!(small.zoom(), 1.0, "one small thing does not fill the window");
}

#[test]
fn it_grows_around_the_pointer() {
    let mut plane = plane();
    let under = plane.under(120.0, 90.0);
    plane.update(turn(1.4, 120.0, 90.0));
    assert!(near(plane.under(120.0, 90.0), under));
    assert!(!plane.is_whole());
    // Two fingers that go apart and to the side at once.
    plane.update(PlaneMsg::Turn { grow: 1.1, dx: 12.0, dy: -5.0, x: 300.0, y: 200.0 });
    let zoom = plane.zoom();
    plane.update(turn(1000.0, 0.0, 0.0));
    assert!(plane.zoom() > zoom && plane.zoom() <= 4.0);
    plane.update(turn(0.0001, 0.0, 0.0));
    assert_eq!(plane.zoom(), 0.5, "not smaller than all of it");
}

#[test]
fn it_is_not_lost_beyond_the_edge() {
    let mut plane = plane();
    plane.update(PlaneMsg::Drag { phase: Phase::Start, dx: 0.0, dy: 0.0 });
    plane.update(PlaneMsg::Drag { phase: Phase::Move, dx: 9000.0, dy: -9000.0 });
    let (left, _) = plane.over(0.0, 0.0);
    let (_, bottom) = plane.over(0.0, 400.0);
    assert!(left <= 740.1 && bottom >= 59.9, "{left} {bottom}");
    plane.update(PlaneMsg::Drag { phase: Phase::End, dx: 9000.0, dy: -9000.0 });
    // What somebody moved stays there when more comes, until they want all of it.
    plane.lay(Area::new(-500.0, 0.0, 1500.0, 400.0), None);
    assert!(!plane.is_whole());
    plane.update(PlaneMsg::Fit);
    assert!(plane.is_whole());
}

#[test]
fn a_part_is_brought_no_further_than_needed() {
    let mut plane = plane();
    let had = plane.over(0.0, 0.0);
    plane.bring(Area::new(480.0, 180.0, 40.0, 40.0), 0.1);
    assert!(near(plane.over(0.0, 0.0), had), "it was seen already");
    plane.update(turn(3.0, 0.0, 0.0));
    plane.cover(300.0, 0.0);
    plane.bring(Area::new(900.0, 100.0, 40.0, 40.0), 0.1);
    let (right, _) = plane.over(940.0, 100.0);
    assert!((right - (500.0 - 28.0)).abs() < 0.01, "not under what covers the right side: {right}");
}

#[test]
fn what_is_too_large_begins_at_its_beginning() {
    let mut plane = Plane::new(0.6, 1.0);
    plane.lay(Area::new(0.0, 0.0, 9000.0, 5000.0), Some((4000.0, 0.0)));
    plane.update(PlaneMsg::Sized(800.0, 600.0));
    assert_eq!(plane.zoom(), 0.6);
    assert!(near(plane.over(4000.0, 0.0), (400.0, 28.0)));
}

// ---- relations --------------------------------------------------------------------

fn sorts() -> [Sort; 2] {
    [Sort::new("person", "Osoby", "Osoba", "person"), Sort::new("project", "Projekty", "Projekt", "flag")]
}

fn some() -> (Vec<Thing>, Vec<Tie>) {
    let things = vec![
        Thing::new("a", "Anna Łąk", "person").about("Prowadzi oba projekty."),
        Thing::new("b", "Bartosz", "person"),
        Thing::new("p", "Oceny", "project"),
        Thing::new("q", "Kopie", "project"),
        Thing::new("z", "Zofia", "person"),
    ];
    let ties = vec![Tie::new("a", "p", "prowadzi").leads(), Tie::new("a", "q", "prowadzi").leads(), Tie::new("b", "p", "pracuje przy"), Tie::new("b", "p", "").guessed(), Tie::new("a", "nikt", "x"), Tie::new("a", "a", "x")];
    (things, ties)
}

fn map() -> Desk<Relations> {
    let mut desk = Desk::new(Relations::new(Locale::new("pl"), "Powiązania", sorts()));
    desk.send(RelationsMsg::Set(Rc::new(some())));
    desk.send(RelationsMsg::Plane(PlaneMsg::Sized(1000.0, 600.0)));
    desk
}

fn classes(desk: &Desk<Relations>, with: &str) -> Vec<String> {
    desk.paper.having("tv-ties__thing").iter().filter(|own| desk.paper.has(**own, with)).map(|own| desk.paper.attr(*own, "aria-label").split(',').next().unwrap_or_default().to_owned()).collect()
}

fn thing(desk: &Desk<Relations>, name: &str) -> u32 {
    let all = desk.paper.having("tv-ties__thing");
    *all.iter().find(|own| desk.paper.attr(**own, "aria-label").starts_with(name)).expect("is on the map")
}

#[test]
fn things_and_ties_are_drawn() {
    let desk = map();
    assert_eq!(desk.paper.having("tv-ties__thing").len(), 5);
    // Ties to nobody and to oneself are not there; two of the same two both are.
    assert_eq!(desk.paper.having("tv-ties__line").len(), 4);
    assert_eq!((desk.paper.having("is-guessed").len(), desk.paper.having("tv-ties__tip").len()), (1, 2));
    assert_eq!(desk.paper.attr(thing(&desk, "Anna"), "aria-label"), "Anna Łąk, Osoba, 2\u{a0}powiązania");
    assert_eq!(desk.words("tv-ties__name").len(), 5, "there is room for every name");
    assert_eq!(desk.words("tv-map__many"), ["3", "2"]);
}

#[test]
fn nothing_lies_on_another() {
    let desk = map();
    let all: Vec<(f64, f64)> = desk.paper.having("tv-ties__thing").iter().map(|own| (desk.paper.place(*own, "x"), desk.paper.place(*own, "y"))).collect();
    for (nth, a) in all.iter().enumerate() {
        for b in &all[..nth] {
            assert!((a.0 - b.0).hypot(a.1 - b.1) > 40.0, "{all:?}");
        }
    }
    // The same things come to the same places.
    let again = map();
    let same: Vec<(f64, f64)> = again.paper.having("tv-ties__thing").iter().map(|own| (again.paper.place(*own, "x"), again.paper.place(*own, "y"))).collect();
    assert_eq!(all, same);
}

#[test]
fn the_chosen_one_shows_its_ties() {
    let mut desk = map();
    desk.press(thing(&desk, "Anna"));
    assert_eq!(desk.given.last(), Some(&("choose", "a".to_owned())));
    assert_eq!((classes(&desk, "is-chosen"), classes(&desk, "is-near"), classes(&desk, "is-dim")), (vec!["Anna Łąk".to_owned()], vec!["Oceny".into(), "Kopie".into()], vec!["Bartosz".into(), "Zofia".into()]));
    assert_eq!((desk.words("tv-map__title"), desk.words("tv-map__sort"), desk.words("tv-map__about")), (vec!["Anna Łąk".to_owned()], vec!["Osoba".to_owned()], vec!["Prowadzi oba projekty.".to_owned()]));
    assert_eq!(desk.words("tv-map__sum"), ["2 powiązania"]);
    // Two steps away is Bartosz; nobody leads to Zofia.
    desk.send(RelationsMsg::Near(2));
    assert_eq!(classes(&desk, "is-dim"), ["Zofia"]);
    // From the list to the other one.
    let row = desk.paper.having("tv-item")[0];
    desk.press(row);
    assert_eq!(classes(&desk, "is-chosen"), ["Oceny"]);
    desk.send(RelationsMsg::Open);
    assert_eq!(desk.given.last(), Some(&("open", "p".to_owned())));
    desk.send(RelationsMsg::Leave);
    assert!(desk.paper.having("tv-map__card").is_empty() && classes(&desk, "is-dim").is_empty());
}

#[test]
fn a_thing_is_found_by_its_name() {
    let mut desk = map();
    desk.send(RelationsMsg::Find("LAK".into()));
    assert_eq!((classes(&desk, "is-near"), desk.words("tv-map__count")), (vec!["Anna Łąk".to_owned()], vec!["1 trafienie".to_owned()]));
    desk.send(RelationsMsg::Next { back: false });
    assert_eq!((classes(&desk, "is-chosen"), desk.words("tv-map__count")), (vec!["Anna Łąk".to_owned()], vec!["1 z 1".to_owned()]));
    desk.send(RelationsMsg::Find("nic takiego".into()));
    assert_eq!(desk.words("tv-map__count"), ["Nie ma"]);
}

#[test]
fn a_kind_is_put_away() {
    let mut desk = map();
    desk.press(thing(&desk, "Oceny"));
    desk.send(RelationsMsg::Turn(1));
    assert_eq!(desk.paper.having("tv-ties__thing").len(), 3);
    assert!(desk.paper.having("tv-ties__line").is_empty() && desk.told.contains(&"leave"));
    desk.send(RelationsMsg::Turn(1));
    assert_eq!(desk.paper.having("tv-ties__thing").len(), 5);
}

#[test]
fn a_hand_moves_a_thing_and_a_finger_the_map() {
    let mut desk = map();
    let own = thing(&desk, "Zofia");
    let had = (desk.paper.place(own, "x"), desk.paper.place(own, "y"));
    let drag = |phase, dx, touch| Event { phase, dx, dy: 0.0, touch, ..Event::default() };
    desk.event(own, On::Drag, drag(Phase::Start, 0.0, false));
    desk.event(own, On::Drag, drag(Phase::Move, 50.0, false));
    let zoom = desk.paper.place(desk.paper.having("tv-plane__sheet")[0], "scale");
    assert!((desk.paper.place(own, "x") - had.0 - 50.0 / zoom).abs() < 0.01);
    desk.event(own, On::Drag, drag(Phase::End, 50.0, false));
    assert_eq!(desk.told.last(), Some(&"moved"));
    // New ones do not take it away from where it was put.
    let put = desk.paper.place(thing(&desk, "Zofia"), "x");
    let (mut things, ties) = some();
    things.push(Thing::new("n", "Nowy", "person"));
    desk.send(RelationsMsg::Set(Rc::new((things, ties))));
    assert_eq!((desk.paper.place(thing(&desk, "Zofia"), "x"), desk.paper.having("tv-ties__thing").len()), (put, 6));
    // Escape puts it back.
    let own = thing(&desk, "Bartosz");
    let had = desk.paper.place(own, "x");
    desk.event(own, On::Drag, drag(Phase::Start, 0.0, false));
    desk.event(own, On::Drag, drag(Phase::Move, 300.0, false));
    desk.event(own, On::Drag, drag(Phase::Cancel, 0.0, false));
    assert!((desk.paper.place(own, "x") - had).abs() < 60.0);
    let sheet = desk.paper.having("tv-plane__sheet")[0];
    let (x, place) = (desk.paper.place(sheet, "x"), desk.paper.place(own, "x"));
    desk.event(own, On::Drag, drag(Phase::Start, 0.0, true));
    desk.event(own, On::Drag, drag(Phase::Move, 40.0, true));
    assert_eq!((desk.paper.place(sheet, "x"), desk.paper.place(own, "x")), (x + 40.0, place));
}

#[test]
fn arrows_go_from_one_to_the_next() {
    let mut desk = map();
    desk.send(RelationsMsg::Shape(Shape::Layers));
    desk.send(RelationsMsg::Step { x: 0.0, y: 0.0 });
    let first = classes(&desk, "is-chosen");
    assert_eq!(first.len(), 1);
    // Whoever leads stands over what they lead.
    desk.send(RelationsMsg::Choose("a".into()));
    desk.send(RelationsMsg::Step { x: 0.0, y: 1.0 });
    let below = classes(&desk, "is-chosen");
    assert!(["Oceny", "Kopie"].contains(&below[0].as_str()), "{below:?}");
    desk.send(RelationsMsg::Step { x: 0.0, y: -1.0 });
    assert_eq!(classes(&desk, "is-chosen").len(), 1);
}

#[test]
fn layers_are_not_one_long_row() {
    let mut desk = Desk::new(Relations::new(Locale::new("pl"), "Powiązania", sorts()).shape(Shape::Layers));
    let things: Vec<Thing> = (0..60).map(|nth| Thing::new(format!("m{nth}"), format!("Rzecz {nth}"), "project")).collect();
    // One stands over forty, and one of those over the rest; only one tie says who leads.
    let ties: Vec<Tie> = (1..60).map(|nth| Tie::new(if nth <= 40 { "m0" } else { "m1" }, format!("m{nth}"), "")).chain([Tie::new("m1", "m2", "").leads()]).collect();
    desk.send(RelationsMsg::Plane(PlaneMsg::Sized(1000.0, 600.0)));
    desk.send(RelationsMsg::Set(Rc::new((things, ties))));
    let at = |name: &str| {
        let own = thing(&desk, name);
        (desk.paper.place(own, "x"), desk.paper.place(own, "y"))
    };
    let all: Vec<(f64, f64)> = desk.paper.having("tv-ties__thing").iter().map(|own| (desk.paper.place(*own, "x"), desk.paper.place(*own, "y"))).collect();
    let wide = all.iter().map(|own| own.0).fold(f64::MIN, f64::max) - all.iter().map(|own| own.0).fold(f64::MAX, f64::min);
    assert!(wide < 1700.0, "{wide}");
    assert!(at("Rzecz 0,").1 < at("Rzecz 1,").1 && at("Rzecz 1,").1 < at("Rzecz 59,").1);
}

#[test]
fn a_large_map_is_laid_out_in_parts() {
    let many = 900;
    let things: Vec<Thing> = (0..many).map(|nth| Thing::new(format!("m{nth}"), format!("Rzecz {nth}"), "project")).collect();
    let ties: Vec<Tie> = (1..many).map(|nth| Tie::new(format!("m{nth}"), format!("m{}", nth / 3), "")).collect();
    let mut desk = Desk::new(Relations::new(Locale::new("pl"), "Powiązania", sorts()));
    desk.send(RelationsMsg::Plane(PlaneMsg::Sized(1000.0, 600.0)));
    desk.send(RelationsMsg::Set(Rc::new((things, ties))));
    assert!(!desk.paper.having("tv-map__waits").is_empty() && desk.paper.having("tv-ties__thing").is_empty(), "nobody sees them run around");
    for _ in 0..60 {
        desk.wait();
    }
    assert_eq!(desk.paper.having("tv-ties__thing").len(), many);
    assert!(desk.words("tv-ties__name").len() < 200, "names do not lie on each other");
}

// ---- who answers to whom ------------------------------------------------------------

fn company() -> Vec<Post> {
    vec![
        Post::new("a", None, "Anna Łąk", "Dyrektor", "Dyrekcja"),
        Post::new("h", Some("a"), "Hubert Sęk", "Sekretariat", "Dyrekcja").helps(),
        Post::new("b", Some("a"), "Bartosz Lis", "Lekarz", "Medycyna").mark(Tone::Warn, "urlop"),
        Post::new("c", Some("a"), "Celina Kos", "Informatyka", "Informatyka"),
        Post::new("d", Some("b"), "Daria Wrona", "Rezydentka", "Medycyna"),
        Post::new("e", Some("b"), "", "Rezydent", "Medycyna"),
        Post::new("f", Some("d"), "Zespół", "Technicy", "Medycyna").people(6),
    ]
}

fn org(changes: bool) -> Desk<Org> {
    let org = Org::new(Locale::new("pl"), "Kto komu podlega").rule(|_, to| if to.people.is_some() { Err("Zespół nie ma podwładnych".into()) } else { Ok(()) });
    let mut desk = Desk::new(if changes { org.changes() } else { org });
    desk.send(OrgMsg::Set(Rc::new(company())));
    desk.send(OrgMsg::Plane(PlaneMsg::Sized(1400.0, 900.0)));
    desk
}

fn post(desk: &Desk<Org>, name: &str) -> u32 {
    let all = desk.paper.having("tv-org__card").into_iter().chain(desk.paper.having("tv-org__row")).filter(|own| !desk.paper.has(*own, "is-carried"));
    let found = all.into_iter().find(|own| desk.paper.attr(*own, "aria-label").starts_with(name));
    found.unwrap_or_else(|| panic!("{name} is not there"))
}

fn at(desk: &Desk<Org>, name: &str) -> (f64, f64) {
    let own = post(desk, name);
    (desk.paper.place(own, "x"), desk.paper.place(own, "y"))
}

fn names(desk: &Desk<Org>, with: &str) -> Vec<String> {
    let all = desk.paper.having("tv-org__card").into_iter().chain(desk.paper.having("tv-org__row"));
    all.filter(|own| desk.paper.has(*own, with)).map(|own| desk.paper.attr(own, "aria-label").split(',').next().unwrap_or_default().to_owned()).collect()
}

fn hand(phase: Phase, x: f64, y: f64) -> Event {
    Event { phase, x, y, in_x: 20.0, in_y: 10.0, ..Event::default() }
}

#[test]
fn everybody_stands_under_whom_they_answer_to() {
    let desk = org(false);
    assert_eq!((desk.paper.having("tv-org__card").len(), desk.paper.having("tv-org__line").len()), (7, 6));
    let (anna, bartosz, celina, daria, hubert) = (at(&desk, "Anna"), at(&desk, "Bartosz"), at(&desk, "Celina"), at(&desk, "Daria"), at(&desk, "Hubert"));
    assert!(anna.1 < hubert.1 && hubert.1 < bartosz.1 && bartosz.1 == celina.1 && bartosz.1 < daria.1);
    assert!(bartosz.0 < anna.0 && anna.0 < celina.0, "the one above stands in the middle");
    // Nobody stands on another.
    let all: Vec<(f64, f64)> = desk.paper.having("tv-org__card").iter().map(|own| (desk.paper.place(*own, "x"), desk.paper.place(*own, "y"))).collect();
    for (nth, a) in all.iter().enumerate() {
        assert!(all[..nth].iter().all(|b| (a.0 - b.0).abs() >= 214.0 || (a.1 - b.1).abs() >= 52.0), "{all:?}");
    }
    assert_eq!(names(&desk, "is-vacant"), ["Wakat"]);
    assert_eq!(desk.paper.attr(post(&desk, "Bartosz"), "aria-label"), "Bartosz Lis, Lekarz, Medycyna, urlop");
    assert_eq!((desk.paper.attr(post(&desk, "Daria"), "aria-level"), desk.paper.attr(post(&desk, "Daria"), "aria-expanded")), ("3".into(), "true".into()));
    // Six of them stand behind one card.
    assert_eq!(desk.words("tv-org__sum"), ["11 osób 1 wakat"]);
}

#[test]
fn a_branch_is_folded_and_the_one_above_it_stays() {
    let mut desk = org(false);
    let was = at(&desk, "Bartosz");
    desk.press(post(&desk, "Daria"));
    let turn = |desk: &Desk<Org>, says: &str| *desk.paper.having("tv-org__turn").iter().find(|own| desk.paper.attr(**own, "aria-label") == says).expect("a button that folds");
    let own = turn(&desk, "Zwiń: Bartosz Lis");
    assert_eq!(desk.paper.words(own), "3", "everybody below, not only those directly");
    desk.press(own);
    assert_eq!((desk.paper.having("tv-org__card").len(), at(&desk, "Bartosz")), (4, was));
    // Whoever was chosen there is not seen any more; the one above is.
    assert_eq!(names(&desk, "is-chosen"), ["Bartosz Lis"]);
    assert_eq!(desk.paper.attr(post(&desk, "Bartosz"), "aria-expanded"), "false");
    let own = turn(&desk, "Rozwiń: Bartosz Lis");
    desk.press(own);
    assert_eq!((desk.paper.having("tv-org__card").len(), at(&desk, "Bartosz")), (7, was));
}

#[test]
fn the_chosen_one_shows_the_way_up() {
    let mut desk = org(false);
    desk.press(post(&desk, "Daria"));
    assert_eq!(desk.given.last(), Some(&("choose", "d".to_owned())));
    assert_eq!((names(&desk, "is-path"), desk.paper.having("tv-org__line").iter().filter(|own| desk.paper.has(**own, "is-path")).count()), (vec!["Anna Łąk".to_owned(), "Bartosz Lis".into()], 2));
    assert_eq!((desk.words("tv-map__title"), desk.words("tv-map__sum")), (vec!["Daria Wrona".to_owned()], vec!["Przełożony".to_owned(), "Bezpośrednio: 1, razem: 1".into()]));
    assert!(!desk.words("tv-btn").contains(&"Przenieś pod…".to_owned()), "nothing can be changed here");
    desk.send(OrgMsg::Open);
    assert_eq!(desk.given.last(), Some(&("open", "d".to_owned())));
    desk.send(OrgMsg::Leave);
    assert!(desk.paper.having("tv-map__card").is_empty() && desk.told.contains(&"leave"));
}

#[test]
fn one_in_a_folded_branch_is_found() {
    let mut desk = org(false);
    desk.send(OrgMsg::TurnAll(true));
    assert_eq!(desk.paper.having("tv-org__card").len(), 4);
    desk.send(OrgMsg::Find("wrzos".into()));
    assert_eq!(desk.words("tv-map__count"), ["Nie ma"]);
    desk.send(OrgMsg::Find("WRÓNA".into()));
    let holds: Vec<String> = desk.paper.having("tv-org__turn").iter().filter(|own| desk.paper.has(**own, "is-found")).map(|own| desk.paper.attr(*own, "aria-label").to_owned()).collect();
    assert_eq!(holds, ["Rozwiń: Bartosz Lis"]);
    desk.send(OrgMsg::Next { back: false });
    assert_eq!((names(&desk, "is-chosen"), desk.words("tv-map__count")), (vec!["Daria Wrona".to_owned()], vec!["1 z 1".to_owned()]));
}

#[test]
fn a_card_is_carried_to_somebody_else() {
    let mut desk = org(true);
    let own = post(&desk, "Daria");
    desk.event(own, On::Drag, hand(Phase::Start, 300.0, 300.0));
    desk.event(own, On::Drag, hand(Phase::Move, 340.0, 320.0));
    assert_eq!(names(&desk, "is-moved"), ["Daria Wrona"]);
    let ghost = desk.paper.having("tv-carried")[0];
    assert_eq!((desk.paper.place(ghost, "x"), desk.paper.place(ghost, "y")), (320.0, 310.0));
    // Its own team cannot be above it, and it is said why.
    let team = post(&desk, "Zespół");
    desk.event(team, On::Over, Event::default());
    assert_eq!((names(&desk, "is-bad"), desk.words("tv-org__why")), (vec!["Zespół".to_owned()], vec!["Nie można przenieść pod siebie ani pod swoich podwładnych".to_owned()]));
    let celina = post(&desk, "Celina");
    let was = at(&desk, "Celina");
    desk.event(celina, On::Over, Event::default());
    assert_eq!((names(&desk, "is-good"), desk.words("tv-org__why")), (vec!["Celina Kos".to_owned()], Vec::<String>::new()));
    desk.event(own, On::Drag, hand(Phase::End, 340.0, 320.0));
    assert!(desk.told.contains(&"move"));
    assert_eq!(at(&desk, "Celina"), was, "the new one above stays where the hand let go");
    assert!(at(&desk, "Daria").1 > was.1 && desk.paper.having("tv-carried").is_empty());
    // Whoever owns the data does not agree.
    desk.send(OrgMsg::Back("Nie wolno".into()));
    desk.press(post(&desk, "Daria"));
    assert_eq!(names(&desk, "is-path"), ["Anna Łąk", "Bartosz Lis"]);
}

#[test]
fn a_new_place_is_chosen_without_carrying() {
    let mut desk = org(true);
    desk.press(post(&desk, "Celina"));
    desk.send(OrgMsg::Moves);
    assert_eq!(desk.words("tv-org__what"), ["Wybierz, pod kogo przenieść: Celina Kos"]);
    assert_eq!(names(&desk, "is-closed"), ["Anna Łąk", "Zespół"], "already above it, and a team");
    desk.press(post(&desk, "Bartosz"));
    assert_eq!((names(&desk, "is-chosen"), names(&desk, "is-path")), (vec!["Celina Kos".to_owned()], vec!["Anna Łąk".to_owned(), "Bartosz Lis".into()]));
    assert!(desk.paper.having("tv-org__asks").is_empty());
    // One that may not is not taken.
    let told = desk.told.iter().filter(|own| **own == "move").count();
    desk.send(OrgMsg::Moves);
    desk.press(post(&desk, "Zespół"));
    assert_eq!(desk.told.iter().filter(|own| **own == "move").count(), told);
}

#[test]
fn the_keys_go_along_the_branches() {
    let mut desk = org(false);
    desk.send(OrgMsg::Step { x: 0, y: 1 });
    assert_eq!(names(&desk, "is-chosen"), ["Anna Łąk"]);
    for (x, y, name) in [(0, 1, "Hubert Sęk"), (1, 0, "Bartosz Lis"), (0, 1, "Daria Wrona"), (1, 0, "Wakat"), (0, -1, "Bartosz Lis"), (1, 0, "Celina Kos")] {
        desk.send(OrgMsg::Step { x, y });
        assert_eq!(names(&desk, "is-chosen"), [name]);
    }
}

#[test]
fn a_narrow_one_is_a_list() {
    let mut desk = org(true);
    desk.send(OrgMsg::Plane(PlaneMsg::Sized(380.0, 600.0)));
    assert!(desk.paper.having("tv-org__card").is_empty());
    assert_eq!(desk.paper.having("tv-org__row").len(), 7);
    desk.press(post(&desk, "Bartosz"));
    assert_eq!((desk.words("tv-org__unit"), desk.paper.having("tv-map__card").len()), (vec!["Medycyna".to_owned()], 0));
    // To the left it folds, and once more goes up.
    desk.send(OrgMsg::Step { x: -1, y: 0 });
    assert_eq!(desk.paper.having("tv-org__row").len(), 4);
    desk.send(OrgMsg::Step { x: -1, y: 0 });
    assert_eq!(names(&desk, "is-chosen"), ["Anna Łąk"]);
    desk.send(OrgMsg::List(false));
    assert!(desk.paper.having("tv-org__row").is_empty() && desk.paper.having("tv-org__plane").len() == 1);
}

#[test]
fn those_who_answer_to_each_other_are_still_seen() {
    let mut desk = Desk::new(Org::new(Locale::new("pl"), "x"));
    desk.send(OrgMsg::Set(Rc::new(vec![Post::new("a", Some("b"), "A", "", ""), Post::new("b", Some("a"), "B", "", ""), Post::new("c", Some("c"), "C", "", ""), Post::new("d", Some("nikt"), "D", "", "")])));
    desk.send(OrgMsg::Plane(PlaneMsg::Sized(1400.0, 900.0)));
    assert_eq!((desk.paper.having("tv-org__card").len(), desk.paper.having("tv-org__line").len()), (4, 1));
}

#[test]
fn those_with_nobody_of_their_own_stand_in_a_column() {
    let mut posts = vec![Post::new("a", None, "Anna", "", "")];
    posts.extend((0..9).map(|nth| Post::new(format!("b{nth}"), Some("a"), format!("Bez {nth}"), "", "")));
    posts.push(Post::new("c", Some("a"), "Celina", "", ""));
    posts.push(Post::new("d", Some("c"), "Daria", "", ""));
    let mut desk = Desk::new(Org::new(Locale::new("pl"), "x").with(&posts));
    desk.send(OrgMsg::Plane(PlaneMsg::Sized(2400.0, 1400.0)));
    // Nine are too many for one column; the order is kept from one to the next.
    let all: Vec<(f64, f64)> = (0..9).map(|nth| at(&desk, &format!("Bez {nth}"))).collect();
    assert!(all[..5].iter().all(|own| own.0 == all[0].0) && all[5..].iter().all(|own| own.0 == all[5].0), "{all:?}");
    assert!(all[..5].windows(2).all(|pair| pair[1].1 - pair[0].1 >= 52.0) && all[5].1 == all[0].1 && all[5].0 - all[0].0 >= 214.0, "{all:?}");
    assert!(at(&desk, "Celina").0 > all[5].0 && at(&desk, "Celina").1 == all[0].1);
    // One alone hangs under the left side of whoever it answers to.
    assert!((at(&desk, "Daria").0 - at(&desk, "Celina").0).abs() <= 40.0 && at(&desk, "Daria").1 > at(&desk, "Celina").1 + 52.0);
}

fn units() -> Vec<Post> {
    let team = |lead: &str, faces: &[&str], vacant: usize| Team { lead: (lead.into(), "Kierownik".into()), faces: faces.iter().map(|own| Str::from(*own)).collect(), vacant };
    vec![
        Post::new("s", None, "Szpital", "Szpital", "").people(20).team(team("Halina Wrzos", &["Ewa Wójcik"], 0)),
        Post::new("r", Some("s"), "Radiologia", "Zakład", "r").people(11).team(team("Tomasz Lis", &["A A", "B B", "C C", "D D", "E E", "F F", "G G", "H H"], 1)),
        Post::new("z", Some("s"), "Zakupy", "Dział", "z").people(1).team(team("", &[], 1)).changed(true),
    ]
}

#[test]
fn a_card_of_a_unit_shows_its_people() {
    let mut desk = Desk::new(Org::new(Locale::new("pl"), "x").with(&units()));
    desk.send(OrgMsg::Plane(PlaneMsg::Sized(1400.0, 900.0)));
    assert_eq!((desk.words("tv-org__boss"), desk.words("tv-org__rest")), (vec!["Halina Wrzos".to_owned(), "Tomasz Lis".into(), "Wakat".into()], vec!["+2".to_owned()]));
    assert_eq!((desk.words("tv-org__gap"), names(&desk, "is-changed")), (vec!["1 wakat".to_owned(), "1 wakat".into()], vec!["Zakupy".to_owned()]));
    assert_eq!(desk.paper.attr(post(&desk, "Zakupy"), "aria-label"), "Zakupy, Dział, Wakat, z");
    // Those further down are in the number of the highest one already.
    assert_eq!(desk.words("tv-org__sum"), ["20 osób 2 wakaty"]);
    let own = desk.says("tv-btn", "2 wakaty");
    desk.press(own);
    assert_eq!(names(&desk, "is-found"), ["Radiologia", "Zakupy"]);
    let own = desk.says("tv-btn", "2 wakaty");
    desk.press(own);
    assert!(names(&desk, "is-found").is_empty());
    let was = at(&desk, "Radiologia");
    desk.press(post(&desk, "Zakupy"));
    assert_eq!(desk.words("tv-map__sum"), ["Należy do"]);
    // With the names only everybody stands closer.
    desk.send(OrgMsg::Leave);
    desk.send(OrgMsg::Brief);
    assert!(desk.paper.having("tv-org__boss").is_empty() && at(&desk, "Radiologia").1 < was.1);
}

#[test]
fn an_owner_who_tells_beside_has_no_second_card() {
    let mut desk = Desk::new(Org::new(Locale::new("pl"), "Widok").with(&units()).quiet());
    desk.send(OrgMsg::Plane(PlaneMsg::Sized(1400.0, 900.0)));
    desk.press(post(&desk, "Radiologia"));
    assert!(desk.paper.having("tv-map__card").is_empty() && desk.paper.having("is-chosen").len() == 1);
    assert_eq!(desk.given.last(), Some(&("choose", "r".to_owned())));
    // As a list the same row stays chosen, and nothing unfolds under it.
    desk.send(OrgMsg::List(true));
    desk.press(post(&desk, "Radiologia"));
    assert!(desk.paper.having("tv-org__more").is_empty() && desk.paper.having("is-chosen").len() == 1);
}

#[test]
fn what_can_be_done_with_a_card_is_the_owners() {
    let can = |own: &Post| if own.under.is_none() { Vec::new() } else { vec![Act::new("edit", "Zmień", "edit"), Act::new("copy", "Powiel", "copy")] };
    let mut desk = Desk::new(Org::new(Locale::new("pl"), "Widok").with(&units()).can(can).turns(&[("units", "Jednostki"), ("people", "Osoby")], 0));
    desk.send(OrgMsg::Plane(PlaneMsg::Sized(1400.0, 900.0)));
    desk.press(post(&desk, "Szpital"));
    assert!(!desk.words("tv-btn").contains(&"Zmień".to_owned()));
    desk.press(post(&desk, "Radiologia"));
    let own = desk.says("tv-btn", "Zmień");
    desk.press(own);
    assert_eq!(desk.given.last(), Some(&("act", "rxedit".to_owned())));
    // The rest of it is in a list.
    desk.send(OrgMsg::Acts);
    assert_eq!(desk.words("tv-item__label").iter().filter(|own| **own == "Powiel").count(), 1);
    desk.send(OrgMsg::Act("copy".into()));
    assert_eq!(desk.given.last(), Some(&("act", "rxcopy".to_owned())));
    assert!(!desk.words("tv-item__label").contains(&"Powiel".to_owned()));
    let own = desk.says("tv-switcher__one", "Osoby");
    desk.press(own);
    assert_eq!(desk.given.last(), Some(&("turn", "people".to_owned())));
}
