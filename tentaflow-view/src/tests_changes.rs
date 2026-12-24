// =============================================================================
// File: tentaflow-view/src/tests_changes.rs
// Purpose: Two versions of a text on the screen: what is shown and what is folded,
//          taking and leaving changes, two people in one place, and long files.
// =============================================================================

use crate::changes::{Changes, ChangesMsg, End, Fate, Way};
use crate::node::{Event, On};
use crate::paper::Desk;
use crate::Locale;

fn desk(changes: Changes) -> Desk<Changes> {
    let mut desk = Desk::new(changes);
    desk.send(ChangesMsg::Sized(1000.0));
    desk
}

fn own(before: &str, after: &str) -> Changes {
    Changes::new(Locale::new("pl"), "text", before, after).named("plik.txt")
}

fn numbered(range: std::ops::RangeInclusive<usize>) -> String {
    range.map(|nth| format!("w{nth}")).collect::<Vec<_>>().join("\n")
}

/// Lines that can be seen: those of a group that is folded cannot.
fn seen(desk: &Desk<Changes>) -> Vec<String> {
    let shut: Vec<u32> = desk.paper.having("tv-delta__fold").into_iter().filter(|own| desk.paper.has(*own, "is-shut")).flat_map(|own| desk.paper.inside(own)).collect();
    desk.paper.having("tv-delta__says").into_iter().filter(|own| !shut.contains(own)).map(|own| desk.paper.words(own)).collect()
}

fn press(desk: &mut Desk<Changes>, part: usize, words: &str) {
    let part = desk.paper.having("tv-delta__part")[part];
    let inside = desk.paper.inside(part);
    let button = inside.into_iter().find(|own| desk.paper.has(*own, "tv-btn") && desk.paper.words(*own) == words).expect("a button with these words");
    desk.press(button);
}

#[test]
fn only_what_is_near_a_change_is_shown() {
    let before = numbered(1..=60);
    let after = before.replace("w10\n", "w10\nnowy\n").replace("w50", "x50");
    let mut desk = desk(own(&before, &after));
    assert_eq!(seen(&desk), ["w8", "w9", "w10", "nowy", "w11", "w12", "w13", "w47", "w48", "w49", "w50", "x50", "w51", "w52", "w53"]);
    assert_eq!(desk.words("tv-delta__gap"), ["7 wierszy bez zmian", "33 wiersze bez zmian", "7 wierszy bez zmian"]);
    assert_eq!(desk.words("tv-delta__counts"), ["+2 \u{2212}1"]);
    // Twenty after the first change, then the ones before the second.
    desk.send(ChangesMsg::Open(1, End::Above));
    assert_eq!(desk.words("tv-delta__gap")[1], "13 wierszy bez zmian");
    assert!(seen(&desk).contains(&"w33".to_owned()) && !seen(&desk).contains(&"w34".to_owned()));
    desk.send(ChangesMsg::Open(1, End::Under));
    assert_eq!(desk.words("tv-delta__gap").len(), 2);
    desk.send(ChangesMsg::Open(0, End::All));
    desk.send(ChangesMsg::Open(1, End::All));
    desk.send(ChangesMsg::Open(2, End::All));
    let lines = seen(&desk);
    let new: Vec<&str> = after.split('\n').collect();
    assert_eq!(lines.iter().filter(|line| *line != "w50").collect::<Vec<_>>(), new.iter().collect::<Vec<_>>());
    // Numbers of the new version go one after another, over the whole of it.
    let numbers: Vec<usize> = desk.words("is-new").iter().filter_map(|own| own.parse().ok()).collect();
    assert_eq!(numbers, (1..=61).collect::<Vec<_>>());
}

#[test]
fn a_few_lines_are_not_folded() {
    let desk = desk(own("a\nb\n1\n2\n3\n4\n5\n6\n7\n8\nc", "a\nB\n1\n2\n3\n4\n5\n6\n7\n8\nC"));
    assert!(desk.paper.having("tv-delta__gap").is_empty());
    assert_eq!(seen(&desk).len(), 13);
}

#[test]
fn taken_and_left() {
    let mut desk = desk(own("a\nb\nc\nd\ne", "a\nB\nc\nd\nE").reviewed());
    let save = |desk: &Desk<Changes>| *desk.paper.having("tv-btn--main").last().expect("the button that saves");
    assert!(desk.paper.has_attr(save(&desk), "disabled"));
    press(&mut desk, 0, "Przyjmij");
    assert_eq!(seen(&desk), ["a", "B", "c", "d", "e", "E"]);
    assert_eq!(desk.keyboard, Some("does-0".into()), "the keyboard is where the button was");
    assert_eq!(desk.words("tv-delta__done"), ["Rozstrzygnięto 1 z 2"]);
    press(&mut desk, 1, "Odrzuć");
    assert_eq!(seen(&desk), ["a", "B", "c", "d", "e"]);
    assert_eq!(desk.control.result(), "a\nB\nc\nd\ne");
    assert!(desk.control.is_done() && !desk.paper.has_attr(save(&desk), "disabled"));
    desk.press(save(&desk));
    assert_eq!(desk.told, ["decided", "decided", "save"]);
    desk.send(ChangesMsg::Saved(Err("Brak miejsca".into())));
    assert!(desk.words("tv-kept")[0].contains("Brak miejsca"));
    press(&mut desk, 0, "Cofnij");
    assert_eq!(desk.control.result(), "a\nb\nc\nd\ne");
    assert!(!desk.control.is_done());
    desk.send(ChangesMsg::Rest(Fate::Taken));
    assert_eq!(desk.control.fates().collect::<Vec<_>>(), [Fate::Taken, Fate::Left], "what was decided stays decided");
}

#[test]
fn two_people_in_one_place() {
    let mut desk = desk(Changes::merge(Locale::new("pl"), "text", "a\nb\nc\nd\ne\nf", "A\nb\nc\nmoje\ne\nf", "a\nb\nc\nich\ne\nF").named("plik.txt"));
    assert_eq!(seen(&desk), ["A", "b", "c", "moje", "ich", "e", "f", "F"], "what only I changed is not asked about");
    desk.send(ChangesMsg::Rest(Fate::Taken));
    assert_eq!(desk.control.fates().collect::<Vec<_>>(), [Fate::Waits, Fate::Taken], "nobody chooses here for a person");
    assert_eq!(desk.control.result(), "A\nb\nc\nmoje\ne\nF");
    press(&mut desk, 0, "Weź obie");
    assert_eq!(desk.control.result(), "A\nb\nc\nmoje\nich\ne\nF");
    press(&mut desk, 0, "Cofnij");
    press(&mut desk, 0, "Weź nową");
    assert_eq!(desk.control.result(), "A\nb\nc\nich\ne\nF");
    assert!(desk.control.is_done());
}

#[test]
fn a_new_file_and_one_that_is_gone() {
    let new = desk(own("", "a\nb"));
    assert_eq!((new.words("tv-tag"), new.words("tv-delta__counts"), seen(&new)), (vec!["Nowy".to_owned()], vec!["+2".to_owned()], vec!["a".to_owned(), "b".to_owned()]));
    assert_eq!(new.control.result(), "");
    let gone = desk(own("a", "").reviewed());
    assert_eq!(gone.words("tv-tag"), ["Usunięty"]);
    let same = desk(own("a", "a").reviewed());
    assert_eq!(same.paper.having("tv-nothing").len(), 1);
    assert!(same.paper.having("tv-delta__foot").is_empty());
}

#[test]
fn words_in_one_line() {
    let desk = desk(own("Wynik po siedmiu dniach.", "Wynik po trzech dniach.").prose());
    assert_eq!((desk.words("is-cut"), desk.words("is-put")), (vec!["siedmiu".to_owned()], vec!["trzech".to_owned()]));
    let desk = self::desk(own("Wynik po siedmiu dniach.", "Wynik po trzech dniach."));
    assert_eq!(desk.words("is-changed"), ["siedmiu", "trzech"]);
}

#[test]
fn side_by_side_only_where_there_is_room() {
    let mut desk = desk(own("a\nb\nc", "a\nB\nnowy\nc").way(Way::Beside));
    assert_eq!(desk.paper.having("tv-delta__two").len(), 4);
    assert_eq!(desk.paper.having("is-none").len(), 1, "nothing stands across from a line that came");
    desk.send(ChangesMsg::Sized(400.0));
    assert!(desk.paper.having("tv-delta__two").is_empty());
    desk.send(ChangesMsg::More);
    assert!(!desk.words("tv-item").contains(&"Obok siebie".to_owned()));
    desk.send(ChangesMsg::Sized(1000.0));
    assert_eq!(desk.paper.having("tv-delta__two").len(), 4, "and it comes back");
}

#[test]
fn from_one_change_to_the_next() {
    let mut desk = desk(own("a\nb\nc\nd\ne", "a\nB\nc\nD\ne"));
    let here = |desk: &Desk<Changes>| desk.paper.having("tv-delta__part").iter().position(|own| desk.paper.has(*own, "is-here"));
    let root = desk.paper.having("tv-delta")[0];
    let next = |desk: &mut Desk<Changes>, shift: bool| {
        desk.event(root, On::Key, Event { text: "F7".into(), shift, ..Event::default() });
        here(desk)
    };
    assert_eq!([next(&mut desk, false), next(&mut desk, false), next(&mut desk, false), next(&mut desk, true)], [Some(0), Some(1), Some(0), Some(1)]);
}

#[test]
fn long_ones() {
    // Ten thousand new lines are not drawn at once, and neither are a thousand changes.
    let mut one = desk(own("a", &format!("a\n{}", numbered(1..=10_000))));
    assert_eq!(one.paper.having("tv-delta__row").len(), 301);
    one.send(ChangesMsg::Lines(0));
    assert_eq!(one.paper.having("tv-delta__row").len(), 601);
    let before = numbered(1..=10_000);
    let after: String = before.split('\n').enumerate().map(|(nth, line)| if nth % 10 == 0 { format!("{line}!") } else { line.to_owned() }).collect::<Vec<_>>().join("\n");
    let many = Changes::new(Locale::new("pl"), "text", &before, &after);
    assert_eq!(many.counts(), (1000, 1000));
    let mut many = desk(many.reviewed());
    assert_eq!(many.paper.having("tv-delta__part").len(), 100);
    many.send(ChangesMsg::Next { back: true });
    assert_eq!(many.paper.having("tv-delta__part").len(), 1000, "the last one was asked for");
    many.paper.touched = 0;
    many.send(ChangesMsg::Decide(3, Fate::Taken));
    assert!(many.paper.touched < 40, "a decision touches {}", many.paper.touched);
}
