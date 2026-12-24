// =============================================================================
// File: tentaflow-view/src/tests_console.rs
// Purpose: A terminal that only shows what the shell says and sends every key, and
//          the log of a job: steps that fold, the end in sight, finding, and how
//          little is drawn of fifty thousand lines.
// =============================================================================

use crate::find::FindMsg;
use crate::ink::Line;
use crate::node::{Caret, Does, Event, On, Phase, Written};
use crate::output::{Output, OutputMsg, Stand};
use crate::paper::Desk;
use crate::terminal::{Grid, Shell, Terminal, TerminalMsg};
use crate::{Control, Locale};

fn at(line: usize, at: usize) -> Caret {
    Caret { line, at }
}

fn grid(revision: u64, cursor: (usize, usize), lines: &[(usize, &str)]) -> Grid {
    Grid { revision, rows: 24, columns: 80, cursor: Some(cursor), lines: lines.iter().map(|(row, says)| (*row, Line::new(says))).collect(), ..Grid::default() }
}

fn does<C: Control>(desk: &mut Desk<C>, class: &str, does: Does, from: Caret, to: Caret, text: &str) {
    let lines = desk.paper.having(class)[0];
    let write = Written { does, from, to, text: text.into(), blocks: Vec::new() };
    assert!(desk.event(lines, On::Write, Event { write: Some(write), phase: Phase::End, ..Event::default() }));
}

// ---- terminal -------------------------------------------------------------------

struct Page {
    desk: Desk<Terminal>,
}

impl Page {
    fn of(terminal: Terminal) -> Page {
        let mut desk = Desk::new(terminal);
        desk.send(TerminalMsg::Letter(7.0, 20.0));
        desk.send(TerminalMsg::Sized(584.0, 496.0));
        desk.wait();
        desk.send(TerminalMsg::Shell(Shell::Runs));
        desk.send(TerminalMsg::Shown(grid(1, (0, 2), &[(0, "$ ")])));
        Page { desk }
    }

    fn new() -> Page {
        Page::of(Terminal::new(Locale::new("pl"), "powłoka"))
    }

    /// What was sent to the shell since the last question.
    fn sent(&mut self) -> String {
        self.desk.told.clear();
        std::mem::take(&mut self.desk.given).into_iter().filter(|own| own.0 == "keys").map(|own| own.1).collect()
    }

    fn marks(&self) -> String {
        self.desk.paper.attr(self.desk.paper.having("tv-term__lines")[0], "marks").to_owned()
    }

    fn key(&mut self, event: Event) -> bool {
        let lines = self.desk.paper.having("tv-term__lines")[0];
        self.desk.event(lines, On::Key, event)
    }

    fn control(&mut self, name: &str) -> bool {
        self.key(Event { text: name.into(), command: true, control: true, ..Event::default() })
    }

    fn does(&mut self, own: Does, from: Caret, to: Caret, text: &str) {
        does(&mut self.desk, "tv-term__lines", own, from, to, text);
    }
}

#[test]
fn a_letter_is_sent_and_not_drawn() {
    let mut page = Page::new();
    assert_eq!(page.sent(), "");
    let before = page.desk.paper.write();
    page.does(Does::Type, at(0, 2), at(0, 2), "ż");
    assert_eq!(page.sent(), "ż");
    assert_eq!(page.desk.paper.write(), before);
    page.desk.send(TerminalMsg::Changed(grid(2, (0, 3), &[(0, "$ ż")])));
    assert_eq!((page.desk.words("tv-term__line")[0].as_str(), page.marks().as_str()), ("$ ż", "0:3,0:3"));
    assert!(page.key(Event { text: "ArrowUp".into(), ..Event::default() }));
    assert!(page.control("c"));
    assert!(!page.key(Event { text: "a".into(), ..Event::default() }), "a letter comes as writing");
    assert_eq!(page.sent(), "\x1b[A\x03");
}

#[test]
fn the_cursor_may_stand_behind_the_letters() {
    let mut page = Page::new();
    page.desk.send(TerminalMsg::Changed(grid(2, (3, 6), &[(3, "ab")])));
    assert_eq!(page.marks(), "3:6,3:6");
    let line = page.desk.paper.having("tv-term__line")[3];
    assert_eq!(page.desk.paper.inside(line).iter().filter(|own| page.desk.paper.words(**own) == "    ").count(), 1, "four gaps are drawn, so the cursor has where to stand");
    let cursor = page.desk.paper.having("tv-term__cursor")[0];
    assert_eq!((page.desk.paper.words_of_place(cursor, "--column"), page.desk.paper.words_of_place(cursor, "--y")), ("6", "68px"));
    page.desk.send(TerminalMsg::Changed(Grid { cursor: None, ..grid(3, (0, 0), &[]) }));
    assert!(page.desk.paper.having("tv-term__cursor").is_empty());
}

#[test]
fn a_missed_state_is_asked_for_and_an_old_one_is_not_shown() {
    let mut page = Page::new();
    page.desk.send(TerminalMsg::Changed(grid(5, (0, 0), &[(0, "z przyszłości")])));
    assert_eq!(page.desk.told.last(), Some(&"resync"));
    assert_eq!(page.desk.words("tv-term__line")[0].trim_end(), "$");
    page.desk.send(TerminalMsg::Shown(grid(5, (1, 0), &[(0, "teraz")])));
    page.desk.send(TerminalMsg::Shown(grid(4, (0, 0), &[(0, "spóźnione")])));
    page.desk.send(TerminalMsg::Changed(grid(5, (0, 0), &[(0, "drugi raz")])));
    assert_eq!(page.desk.words("tv-term__line")[0], "teraz");
    // A new shell counts from the beginning.
    page.desk.send(TerminalMsg::Shell(Shell::Opens));
    page.desk.send(TerminalMsg::Shown(grid(1, (0, 0), &[(0, "nowa")])));
    assert_eq!(page.desk.words("tv-term__line")[0], "nowa");
}

#[test]
fn the_size_is_told_once_the_window_rests() {
    let mut page = Page::new();
    let size = |page: &Page| page.desk.given.iter().filter(|own| own.0 == "size").map(|own| own.1.clone()).collect::<Vec<_>>();
    assert_eq!(size(&page), ["24x80"]);
    for wide in 0..20 {
        page.desk.send(TerminalMsg::Sized(584.0 - 7.0 * f64::from(wide), 496.0));
    }
    page.desk.wait();
    assert_eq!(size(&page), ["24x80", "24x61"]);
    page.desk.send(TerminalMsg::Sized(584.0 - 7.0 * 19.0 + 1.0, 496.0));
    page.desk.wait();
    assert_eq!(size(&page).len(), 2, "one pixel is no news");
}

#[test]
fn what_is_marked_is_copied_and_then_ctrl_c_stops_again() {
    let mut page = Page::new();
    page.desk.send(TerminalMsg::Changed(grid(2, (2, 0), &[(0, "$ ls"), (1, "dane  kopie   ")])));
    page.does(Does::Go, at(0, 2), at(1, 4), "");
    assert_eq!(page.marks(), "0:2,1:4");
    assert!(!page.control("c"), "the browser copies");
    page.does(Does::Copy, at(0, 2), at(1, 4), "");
    assert_eq!(page.desk.copied.last().map(String::as_str), Some("ls\ndane"));
    assert_eq!((page.marks().as_str(), page.sent().as_str()), ("2:0,2:0", ""));
    assert!(page.control("c"));
    assert_eq!(page.sent(), "\x03");
    // New lines do not take away what is marked, a letter does.
    page.does(Does::Go, at(0, 0), at(0, 4), "");
    page.desk.send(TerminalMsg::Changed(grid(3, (4, 0), &[(3, "x")])));
    assert_eq!(page.marks(), "0:0,0:4");
    page.does(Does::Type, at(0, 0), at(0, 4), "q");
    page.desk.send(TerminalMsg::Changed(grid(4, (4, 1), &[(4, "q")])));
    assert_eq!((page.marks().as_str(), page.sent().as_str()), ("4:1,4:1", "q"));
}

#[test]
fn many_lines_are_pasted_only_after_a_yes() {
    let mut page = Page::new();
    page.does(Does::Paste, at(0, 2), at(0, 2), "ls -la");
    assert_eq!(page.sent(), "ls -la");
    page.does(Does::Paste, at(0, 2), at(0, 2), "a\nb\x1b[201~\n");
    assert_eq!(page.sent(), "");
    assert_eq!(page.desk.words("tv-term__what"), ["Wklejasz 2 wiersze. Każdy wykona się od razu."]);
    assert_eq!(page.desk.keyboard, Some("paste".into()));
    page.desk.send(TerminalMsg::Paste(true));
    assert_eq!(page.sent(), "a\rb[201~\r");
    assert_eq!(page.desk.keyboard, Some("lines".into()));
    // A program that knows pasting gets it as one piece, and nothing in it ends that piece.
    page.desk.send(TerminalMsg::Changed(Grid { knows_paste: true, ..grid(2, (0, 2), &[]) }));
    page.does(Does::Paste, at(0, 2), at(0, 2), "a\nb\x1b[201~c");
    assert_eq!(page.sent(), "\x1b[200~a\rb[201~c\x1b[201~");
}

#[test]
fn a_keyboard_on_the_screen_writes_in_the_page() {
    let mut page = Page::new();
    page.desk.send(TerminalMsg::Changed(grid(2, (0, 6), &[(0, "$ kota")])));
    page.does(Does::Line, at(0, 7), at(0, 7), "$ kotar");
    assert_eq!(page.sent(), "r");
    page.does(Does::Line, at(0, 5), at(0, 5), "$ kot");
    assert_eq!(page.sent(), "\x7f");
    // A whole word is put right.
    page.does(Does::Line, at(0, 7), at(0, 7), "$ kopie");
    assert_eq!(page.sent(), "\x7f\x7fpie");
    page.does(Does::Line, at(0, 7), at(0, 7), "$ kota\u{a0}");
    assert_eq!(page.sent(), " ");
    page.desk.send(TerminalMsg::Changed(grid(3, (0, 2), &[(0, "$ ")])));
    page.does(Does::Line, at(0, 3), at(0, 3), "$ x");
    assert_eq!(page.sent(), "x", "the gap after the sign is there already");
    page.desk.send(TerminalMsg::Changed(grid(4, (0, 6), &[(0, "$ kota")])));
    page.does(Does::Back, at(0, 0), at(0, 0), "");
    page.does(Does::Break, at(0, 6), at(0, 6), "");
    assert_eq!(page.sent(), "\x7f\r");
    // Ctrl from the row over the keyboard holds for one letter.
    page.desk.press(page.desk.says("tv-term__key", "Ctrl"));
    page.does(Does::Line, at(0, 7), at(0, 7), "$ kotad");
    page.does(Does::Line, at(0, 7), at(0, 7), "$ kotad");
    assert_eq!(page.sent(), "\x04d");
}

#[test]
fn nothing_is_sent_to_a_shell_that_is_not_there() {
    let mut page = Page::new();
    page.desk.send(TerminalMsg::Shell(Shell::Lost));
    assert_eq!(page.desk.words("tv-term__what"), ["Połączenie przerwane, łączę ponownie"]);
    page.does(Does::Type, at(0, 2), at(0, 2), "x");
    assert!(!page.control("c"));
    page.desk.send(TerminalMsg::Shell(Shell::Ended(1)));
    assert_eq!(page.desk.words("tv-term__what"), ["Zakończono z kodem 1"]);
    page.does(Does::Paste, at(0, 2), at(0, 2), "a\nb");
    assert_eq!(page.sent(), "");
    let again = page.desk.says("tv-btn", "Otwórz ponownie");
    page.desk.press(again);
    assert_eq!(page.desk.told, ["again"]);
    let mut other = Page::of(Terminal::new(Locale::new("pl"), "cudza").read_only());
    other.does(Does::Type, at(0, 2), at(0, 2), "x");
    assert_eq!((other.sent().as_str(), other.desk.given.len()), ("", 0), "who only looks does not change the size either");
}

#[test]
fn lines_that_went_over_the_top_can_be_read() {
    let mut page = Page::new();
    page.desk.send(TerminalMsg::Past((0..5200).map(|nth| Line::new(&format!("w{nth}"))).collect()));
    assert!(page.desk.paper.having("tv-term__line").len() < 90);
    let sheet = page.desk.paper.having("tv-term__sheet")[0];
    // The screen fills the place, so nothing of the past looks out above it.
    assert_eq!(page.desk.paper.place(sheet, "h"), 8.0 + 5000.0 * 20.0 + 496.0);
    assert_eq!(page.marks(), "5000:2,5000:2");
    page.desk.send(TerminalMsg::Scrolled { top: 0.0, under: 9000.0 });
    assert_eq!(page.desk.words("tv-term__line")[0], "w200");
    // A screen larger than the place is as high as what is in it.
    page.desk.send(TerminalMsg::Sized(584.0, 200.0));
    assert_eq!(page.desk.paper.place(sheet, "h"), 8.0 + 5000.0 * 20.0 + 36.0);
    assert_eq!(page.desk.paper.having("tv-term__line").iter().filter(|own| page.desk.paper.words(**own).is_empty()).count(), 0, "no empty rows under it");
    // Writing brings the end back.
    page.does(Does::Type, at(5000, 2), at(5000, 2), "x");
    assert!(page.desk.paper.having("tv-term__end").iter().all(|own| !page.desk.paper.has(*own, "is-on")));
}

// ---- the log of a job -------------------------------------------------------------

fn log(output: Output) -> Desk<Output> {
    let mut desk = Desk::new(output);
    desk.send(OutputMsg::Letter(7.0, 20.0));
    desk.send(OutputMsg::Sized(900.0, 400.0));
    desk
}

fn new() -> Output {
    Output::new(Locale::new("pl")).named("Wdrożenie")
}

fn came(desk: &mut Desk<Output>, says: &str, second: i64) {
    desk.send(OutputMsg::Came { says: says.into(), at: Some(second * 1000) });
}

fn step(desk: &mut Desk<Output>, name: &str, second: i64) {
    desk.send(OutputMsg::Step { name: name.into(), at: Some(second * 1000) });
}

fn y(desk: &Desk<Output>, id: u32) -> String {
    desk.paper.words_of_place(id, "--y").to_owned()
}

#[test]
fn steps_fold_when_they_are_done() {
    let mut desk = log(new().planned(["Pobieranie", "Budowa", "Start"]));
    assert_eq!(desk.words("tv-out__name"), ["Pobieranie", "Budowa", "Start"]);
    assert!(desk.words("tv-out__state")[0].contains("Czeka na start"));
    step(&mut desk, "Pobieranie", 0);
    came(&mut desk, "a\nb\n", 1);
    assert_eq!(desk.words("tv-out__line"), ["a", "b"]);
    step(&mut desk, "Budowa", 3);
    assert!(desk.words("tv-out__line").is_empty(), "the lines of what is done are folded");
    assert_eq!((desk.words("tv-out__many"), &desk.words("tv-out__took")[..]), (vec!["2 wiersze".to_owned()], &["3 s".to_owned(), "0 s".to_owned()][..]));
    came(&mut desk, "error: nie ma pliku\n", 4);
    desk.send(OutputMsg::Over { how: Stand::Failed("Kod 1".into()), at: Some(5000) });
    assert_eq!(desk.words("tv-out__line"), ["error: nie ma pliku"], "what went wrong stays open");
    assert!(desk.words("tv-out__state")[0].contains("Nie udało się po 5 s"));
    assert_eq!((desk.words("tv-out__why"), desk.words("tv-out__problems")), (vec!["Kod 1".to_owned()], vec!["1 błąd".to_owned()]));
    let signs: Vec<String> = desk.paper.having("tv-out__sign").iter().map(|own| desk.paper.attr(*own, "aria-label").to_owned()).collect();
    assert_eq!(signs, ["Gotowe", "Nie udało się", "Pominięty"]);
    // Opened by hand, with everything under it moved.
    let heads = desk.paper.having("tv-out__step");
    assert_eq!((y(&desk, heads[1]), y(&desk, heads[2])), ("34px".into(), "88px".into()));
    desk.press(heads[0]);
    assert_eq!(desk.words("tv-out__line"), ["a", "b", "error: nie ma pliku"]);
    assert_eq!(y(&desk, desk.paper.having("tv-out__step")[1]), "74px");
}

#[test]
fn a_long_step_that_folds_leaves_no_empty_place() {
    let mut desk = log(new().planned(["Budowa", "Start"]));
    step(&mut desk, "Budowa", 0);
    came(&mut desk, &"wiersz\n".repeat(300), 0);
    desk.send(OutputMsg::Scrolled { top: 5700.0, under: 0.0 });
    step(&mut desk, "Start", 1);
    came(&mut desk, "gotowe\n", 1);
    assert_eq!(desk.words("tv-out__name"), ["Budowa", "Start"]);
    assert_eq!(desk.words("tv-out__line"), ["gotowe"]);
}

#[test]
fn a_step_somebody_reads_stays_open() {
    let mut desk = log(new());
    step(&mut desk, "Pierwszy", 0);
    came(&mut desk, &"wiersz\n".repeat(60), 0);
    desk.send(OutputMsg::Scrolled { top: 100.0, under: 700.0 });
    step(&mut desk, "Drugi", 1);
    assert!(!desk.words("tv-out__line").is_empty());
    came(&mut desk, "x\ny\nz\n", 1);
    assert_eq!(desk.words("tv-out__end"), ["Nowe wiersze: 3"]);
    assert_eq!(desk.words("tv-out__pin").len(), 1, "the name of the step is still seen");
    desk.send(OutputMsg::Scrolled { top: 1000.0, under: 0.0 });
    assert_eq!(desk.words("tv-out__end"), ["Na koniec"]);
}

#[test]
fn a_bar_of_progress_is_one_line() {
    let mut desk = log(new());
    for share in 0..=100 {
        came(&mut desk, &format!("\r{share:3}% pobrane"), 0);
    }
    came(&mut desk, "\nkoniec\n", 1);
    assert_eq!(desk.words("tv-out__line"), ["100% pobrane", "koniec"]);
    assert_eq!(desk.words("tv-out__count"), ["2 wiersze"]);
    // Lines that still change belong to their step only.
    step(&mut desk, "Obrazy", 2);
    came(&mut desk, "a: czeka\nb: czeka\n", 2);
    came(&mut desk, "\x1b[9A\x1b[2Ka: jest\n\x1b[2Kb: jest\n", 3);
    assert_eq!(desk.words("tv-out__line"), ["100% pobrane", "koniec", "a: jest", "b: jest"]);
}

#[test]
fn only_what_is_seen_is_drawn_of_a_long_log() {
    let mut desk = log(new());
    let many: String = (1..=30_000).map(|nth| format!("wiersz {nth}\n")).collect();
    came(&mut desk, &many, 0);
    assert!(desk.paper.having("tv-out__line").len() < 60);
    desk.send(OutputMsg::Scrolled { top: 29_980.0 * 20.0, under: 0.0 });
    desk.wait();
    desk.paper.touched = 0;
    came(&mut desk, "jeszcze jeden\n", 1);
    assert!(desk.paper.touched < 60, "one line is not the whole log: {}", desk.paper.touched);
    assert_eq!(desk.words("tv-out__number").last().map(String::as_str), Some("30001"));
    // The oldest go when there are too many, and the numbers stay.
    came(&mut desk, &many, 2);
    assert_eq!(desk.words("tv-out__gone"), ["Pominięto najstarsze: 5000"]);
    desk.send(OutputMsg::Scrolled { top: 0.0, under: 900_000.0 });
    assert_eq!((desk.words("tv-out__number")[0].as_str(), desk.words("tv-out__line")[0].as_str()), ("5001", "wiersz 5001"));
}

#[test]
fn finds_what_is_folded_and_goes_to_what_went_wrong() {
    let mut desk = log(new());
    step(&mut desk, "Pierwszy", 0);
    came(&mut desk, "alfa\nbeta alfa\n0 errors, 0 failed\n", 0);
    step(&mut desk, "Drugi", 1);
    came(&mut desk, "gamma\nwarning: mało miejsca\nerror: brak pliku\n", 1);
    assert_eq!(desk.words("tv-out__line").len(), 3);
    desk.send(OutputMsg::Find(FindMsg::Open { replaces: false }));
    desk.send(OutputMsg::Find(FindMsg::Says("alfa".into())));
    assert_eq!((desk.words("tv-find__count"), desk.words("is-hit")), (vec!["1 z 2".to_owned()], vec!["alfa".to_owned(), "alfa".to_owned()]));
    desk.send(OutputMsg::Find(FindMsg::Next { back: false }));
    let lines = desk.paper.having("tv-out__lines")[0];
    assert_eq!((desk.words("tv-find__count"), desk.paper.attr(lines, "marks")), (vec!["2 z 2".to_owned()], "1:5,1:9"));
    // New lines are looked through too.
    came(&mut desk, "alfa\n", 2);
    assert_eq!(desk.words("tv-find__count"), ["2 z 3"]);
    desk.send(OutputMsg::Find(FindMsg::Shut));
    assert!(desk.words("is-hit").is_empty());
    assert_eq!(desk.words("tv-out__problems"), ["1 błąd, 1 uwaga"]);
    desk.send(OutputMsg::NextProblem);
    assert!(desk.paper.attr(desk.paper.having("tv-out__lines")[0], "marks").starts_with("4:0,"));
    desk.send(OutputMsg::NextProblem);
    assert!(desk.paper.attr(desk.paper.having("tv-out__lines")[0], "marks").starts_with("5:0,"));
}

#[test]
fn copies_lines_that_are_not_drawn() {
    let mut desk = log(new());
    came(&mut desk, &(1..=500).map(|nth| format!("w{nth}\n")).collect::<String>(), 0);
    does(&mut desk, "tv-out__lines", Does::Copy, at(1, 0), at(400, 2), "");
    let copied = desk.copied.last().expect("a copy").clone();
    assert!(copied.starts_with("w2\nw3\n") && copied.ends_with("w400\nw4"));
    desk.send(OutputMsg::Save);
    assert_eq!(desk.told, ["save"]);
}

#[test]
fn long_lines_break_on_a_phone() {
    let mut desk = log(new());
    came(&mut desk, &format!("{}\nb\n", "a".repeat(100)), 0);
    let tops = |desk: &Desk<Output>| desk.paper.having("tv-out__line").iter().map(|own| y(desk, *own)).collect::<Vec<_>>();
    assert_eq!(tops(&desk), ["0px", "20px"]);
    desk.send(OutputMsg::Sized(322.0, 400.0));
    // 322 - 14 - 28 is forty letters.
    assert_eq!(tops(&desk), ["0px", "60px"]);
    desk.send(OutputMsg::Wrap);
    assert_eq!(tops(&desk), ["0px", "20px"]);
}
