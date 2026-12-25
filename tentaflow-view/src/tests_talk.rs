// =============================================================================
// File: tentaflow-view/src/tests_talk.rs
// Purpose: Text with structure, a conversation and agents at work, used through
//          what stands on the screen.
// =============================================================================

use std::cell::Cell;
use std::rc::Rc;

use crate::agents::{Ask, Goes, Run, Runs, RunsMsg};
use crate::code::{self, Look};
use crate::compose::{Compose, ComposeMsg, Draft};
use crate::data::{Taken, Wants};
use crate::files::{FilesMsg, Went};
use crate::node::{Event, On, Phase};
use crate::paper::Desk;
use crate::prose::{bare, read, runs, Block};
use crate::gauges::{bar, Gauge};
use crate::node::{boxed, Node};
use crate::run::{Control, Cx, Nested, Task};
use crate::talk::{Act, Aside, End, Offer, Remark, Speech, Talk, TalkMsg};
use crate::threads::{Thread, Threads, ThreadsMsg};
use crate::voice::VoiceMsg;
use crate::{Locale, Tone};

// ---- text with structure -------------------------------------------------------

/// The looks of a line in letters: `s` strong, `i` soft, `c` code, `x` crossed,
/// `l` link.
fn looks(line: &str) -> Vec<(String, String)> {
    let all = runs(line, false).into_iter().map(|run| {
        let marks = [(run.strong, 's'), (run.soft, 'i'), (run.code, 'c'), (run.gone, 'x'), (run.link.is_some(), 'l')];
        (marks.iter().filter(|(yes, _)| *yes).map(|(_, mark)| *mark).collect(), run.text.to_string())
    });
    all.collect()
}

fn pairs(all: &[(&str, &str)]) -> Vec<(String, String)> {
    all.iter().map(|(look, text)| ((*look).to_owned(), (*text).to_owned())).collect()
}

#[test]
fn marks_in_a_line_change_the_look_and_nothing_else_does() {
    assert_eq!(looks("ma **1 284 badania** i *trzy* braki"), pairs(&[("", "ma "), ("s", "1 284 badania"), ("", " i "), ("i", "trzy"), ("", " braki")]));
    assert_eq!(looks("**razem *obie* naraz**"), pairs(&[("s", "razem "), ("si", "obie"), ("s", " naraz")]));
    assert_eq!(looks("*tylko **obie***"), pairs(&[("i", "tylko "), ("si", "obie")]));
    assert_eq!(looks("pole `a * b * c` i ~~stare~~"), pairs(&[("", "pole "), ("c", "a * b * c"), ("", " i "), ("x", "stare")]));
    assert_eq!(looks("2 * 3 * 4 oraz moja_nazwa_pola i __init__"), pairs(&[("", "2 * 3 * 4 oraz moja_nazwa_pola i "), ("s", "init")]));
    assert_eq!(looks(r"\*bez\* i 5 \% oraz C:\dane"), pairs(&[("", r"*bez* i 5 % oraz C:\dane")]));
    assert_eq!(looks("jeden<br>dwa &amp; trzy <b>x</b>"), pairs(&[("", "jeden\ndwa & trzy <b>x</b>")]));
}

#[test]
fn only_an_address_of_a_page_becomes_a_link() {
    let link = |line: &str| runs(line, false).into_iter().find_map(|run| run.link.map(|address| (run.text.to_string(), address.to_string())));
    assert_eq!(link("patrz [normy](https://gov.pl/a)."), Some(("normy".into(), "https://gov.pl/a".into())));
    assert_eq!(link("patrz https://gov.pl/a, potem"), Some(("https://gov.pl/a".into(), "https://gov.pl/a".into())));
    for bad in ["[x](javascript:alert(1))", "[x](data:text/html,1)", "[x](/api/admin)", "[x](JaVaScRiPt:alert(1))", "![kot](file:///etc/passwd)"] {
        assert_eq!(link(bad), None, "{bad}");
    }
}

#[test]
fn blocks_are_told_apart() {
    let blocks = read("# Raport\nDwa zdania\nw akapicie.\n\n---\n> cytat\n> dalej\n\n```sql\nSELECT 1\n\n-- # nie nagłówek\n```\nKoniec.", false);
    let kinds: Vec<&str> = blocks
        .iter()
        .map(|block| match block {
            Block::Words(_) => "words",
            Block::Head(1, _) => "head",
            Block::Code { .. } => "code",
            Block::Quote(_) => "quote",
            Block::Rule => "rule",
            _ => "other",
        })
        .collect();
    assert_eq!(kinds, ["head", "words", "rule", "quote", "code", "words"]);
    assert!(matches!(&blocks[4], Block::Code { language, text } if &**language == "sql" && &**text == "SELECT 1\n\n-- # nie nagłówek"));
    assert_eq!(bare(&blocks), "Raport\nDwa zdania\nw akapicie.\ncytat\ndalej\nSELECT 1\n\n-- # nie nagłówek\nKoniec.");
}

#[test]
fn a_list_holds_lists_tasks_and_numbers() {
    let blocks = read("3. trzy\n   - w środku\n   - drugi\n\n4. cztery\n\nkoniec", false);
    let Block::List { first: Some(3), items } = &blocks[0] else { panic!("{blocks:?}") };
    assert_eq!(items.len(), 2);
    assert!(matches!(&items[0].blocks[1], Block::List { first: None, items } if items.len() == 2));
    assert_eq!(bare(&blocks[1..]), "koniec");
    let tasks = read("- [x] zrobione\n- [ ] czeka\n- zwykłe", false);
    let Block::List { items, .. } = &tasks[0] else { panic!("{tasks:?}") };
    assert_eq!(items.iter().map(|item| item.done).collect::<Vec<_>>(), [Some(true), Some(false), None]);
}

#[test]
fn a_table_knows_its_columns_and_a_cell_may_have_a_bar_in_it() {
    let blocks = read("| Pole | Ile |\n|:--|--:|\n| a\\|b | **2** |\n| c |\n\npo", false);
    let Block::Table { head, ends, rows } = &blocks[0] else { panic!("{blocks:?}") };
    assert_eq!((head.len(), ends.as_slice(), rows.len()), (2, [false, true].as_slice(), 2));
    assert_eq!(&*rows[0][0][0].text, "a|b");
    assert!(rows[0][1][0].strong);
    assert_eq!(bare(&blocks[1..]), "po");
}

#[test]
fn what_is_not_closed_yet_looks_as_if_it_were() {
    let last = |source: &str| match read(source, true).pop() {
        Some(Block::Words(runs)) => runs.last().map(|run| (run.text.to_string(), run.strong, run.code)),
        _ => None,
    };
    assert_eq!(last("Razem **1 28"), Some(("1 28".into(), true, false)));
    assert_eq!(last("Pole `daw"), Some(("daw".into(), false, true)));
    assert_eq!(last("Patrz [normy](https://go"), Some(("normy".into(), false, false)));
    // Marks of a table wait until there is a table.
    assert_eq!(read("Oto:\n\n| Pole | Il", true).len(), 1);
    assert!(matches!(read("```py\nx = 1", true).last(), Some(Block::Code { .. })));
}

#[test]
fn any_text_is_read_without_a_mistake() {
    // Every beginning of a hard text, the way it comes from a model.
    let hard = "**ż* _ą_ `` ` `` [ę](ó \\ ![] ~~~\n1.\n-\n> \n| |\n|-|\n#\n***\n- [ ] \n  ```\n\t* x ***łódź*** __a_b__ https:// &lt; <br 😀";
    for (at, _) in hard.char_indices() {
        for writes in [false, true] {
            bare(&read(&hard[..at], writes));
            bare(&read(&hard[at..], writes));
        }
    }
}

#[test]
fn code_is_coloured_and_stays_the_same_text() {
    let sql = "SELECT count(*) FROM dawki -- wszystkie\nWHERE rodzaj = 'TK' AND ile > 12.5";
    let parts = code::parts("sql", sql);
    assert_eq!(parts.iter().map(|(_, piece)| *piece).collect::<String>(), sql);
    for (look, piece) in [(Look::Word, "SELECT"), (Look::Remark, "-- wszystkie"), (Look::Text, "'TK'"), (Look::Number, "12.5")] {
        assert!(parts.contains(&(look, piece)), "{piece}: {parts:?}");
    }
    assert!(code::parts("json", "{\"ile\": 3}").contains(&(Look::Name, "\"ile\"")));
    // A mistake in one line does not colour the next one.
    assert!(code::parts("python", "x = 'abc\nreturn x").contains(&(Look::Word, "return")));
}

// ---- a conversation --------------------------------------------------------------

fn talk() -> Desk<Talk> {
    let talk = Talk::new("Anna Kowalska", "Asystent", Locale::new("pl").now(|| 1_766_588_400_000));
    Desk::new(talk.compose(|compose| compose.files(Wants::ends(&["pdf", "png"]).most(1e6)).spoken()))
}

fn write(desk: &mut Desk<Talk>, says: &str) {
    let area = desk.paper.having("tv-write__area")[0];
    assert!(desk.event(area, On::Input, Event { text: says.into(), ..Event::default() }));
}

fn key(desk: &mut Desk<Talk>, text: &str, shift: bool) -> bool {
    let area = desk.paper.having("tv-write__area")[0];
    desk.event(area, On::Key, Event { text: text.into(), shift, own: true, ..Event::default() })
}

#[test]
fn a_question_gets_an_answer_word_by_word() {
    let mut desk = talk();
    write(&mut desk, "  Ile badań?  ");
    assert!(!key(&mut desk, "Enter", true), "Shift+Enter begins a new line");
    assert!(key(&mut desk, "Enter", false));
    assert_eq!(desk.told, ["say"]);
    assert_eq!(desk.words("tv-said__bubble"), ["Ile badań?"]);
    let area = desk.paper.having("tv-write__area")[0];
    assert_eq!(desk.paper.attr(area, "value"), "");
    // Before the first word there is something to look at.
    assert_eq!(desk.words("tv-said__doing"), ["Myśli"]);
    let answer = desk.control.writing().expect("an answer");
    desk.send(TalkMsg::Doing(answer, "Pytam tabelę".into()));
    desk.send(TalkMsg::More(answer, "Było **12".into()));
    assert_eq!(desk.words("tv-said__doing"), ["Pytam tabelę"]);
    assert_eq!(desk.words("is-strong"), ["12"]);
    desk.send(TalkMsg::More(answer, "84** badania.".into()));
    desk.send(TalkMsg::Over(answer, End::Done));
    assert_eq!(desk.words("tv-p")[0].split_whitespace().collect::<Vec<_>>(), ["Było", "1284", "badania."]);
    assert_eq!(desk.words("tv-way__head"), ["1 krok"]);
    assert!(desk.paper.having("tv-caret").is_empty());
}

#[test]
fn while_somebody_answers_the_button_stops_it_and_late_words_are_dropped() {
    let mut desk = talk();
    write(&mut desk, "Raz");
    key(&mut desk, "Enter", false);
    let answer = desk.control.writing().expect("an answer");
    desk.send(TalkMsg::More(answer, "Pierw".into()));
    write(&mut desk, "Dwa");
    key(&mut desk, "Enter", false);
    assert_eq!(desk.told, ["say"], "two questions do not go at once");
    desk.send(TalkMsg::Compose(ComposeMsg::Stop));
    assert_eq!(desk.told, ["say", "stop"]);
    desk.send(TalkMsg::More(answer, "sze zdanie".into()));
    assert_eq!(desk.words("tv-p"), ["Pierw"]);
    assert_eq!(desk.words("tv-notice__title"), ["Zatrzymano"]);
    // The question that waited is still there.
    key(&mut desk, "Enter", false);
    assert_eq!(desk.words("tv-said__bubble"), ["Raz", "Dwa"]);
}

#[test]
fn an_answer_that_failed_is_asked_for_again_in_its_place() {
    let mut desk = talk();
    write(&mut desk, "Raz");
    key(&mut desk, "Enter", false);
    let answer = desk.control.writing().expect("an answer");
    desk.send(TalkMsg::Over(answer, End::Failed("Model nie odpowiada".into())));
    assert!(desk.words("tv-notice")[0].starts_with("Nie udało się odpowiedzieć Model nie odpowiada"));
    desk.send(TalkMsg::Again(answer));
    assert_eq!(desk.told, ["say", "again"]);
    assert_eq!(desk.control.writing(), Some(answer));
    assert!(desk.paper.having("tv-notice").is_empty());
}

#[test]
fn a_message_waits_for_its_files_and_takes_them_along() {
    let mut desk = talk();
    let place = desk.paper.having("tv-talk")[0];
    let file = |ticket, name: &str| Taken { ticket, name: name.into(), path: "".into(), size: 2e5, kind: "".into(), picture: None, is_folder: false };
    // Anywhere on the conversation.
    assert!(desk.event(place, On::Files, Event { files: vec![file(1, "opis.pdf"), file(2, "wirus.exe")], phase: Phase::End, ..Event::default() }));
    assert_eq!(desk.told, ["file"]);
    write(&mut desk, "Przeczytaj");
    key(&mut desk, "Enter", false);
    assert_eq!(desk.told, ["file"], "it is not there yet");
    desk.send(TalkMsg::Compose(ComposeMsg::Files(FilesMsg::Went(1, Went::Done("".into())))));
    key(&mut desk, "Enter", false);
    assert_eq!(desk.told, ["file", "say"]);
    assert!(desk.words("tv-said__files")[0].contains("opis.pdf"), "{:?}", desk.words("tv-said__files"));
    assert!(desk.paper.having("tv-pieces").is_empty());
}

#[test]
fn a_question_of_the_agent_is_answered_with_a_digit_or_in_words() {
    let ask = |id: &str| Ask { id: id.into(), who: "Asystent".into(), what: "Który okres?".into(), choices: vec!["Grudzień".into(), "Cały rok".into()], leave: None };
    let mut desk = talk();
    desk.send(TalkMsg::Ask(Some(ask("a"))));
    assert_eq!(desk.words("tv-asks__says"), ["Grudzień", "Cały rok"]);
    assert!(!key(&mut desk, "3", false), "there is no third answer");
    assert!(key(&mut desk, "2", false));
    assert_eq!(desk.told, ["answer"]);
    assert!(desk.paper.having("tv-asks").is_empty());
    desk.send(TalkMsg::Ask(Some(ask("b"))));
    write(&mut desk, "Rok 202");
    assert!(!key(&mut desk, "2", false), "a digit in a sentence is a digit");
    key(&mut desk, "Enter", false);
    assert_eq!(desk.told, ["answer", "answer"]);
    // It is an answer, not a new question.
    assert!(desk.paper.having("tv-said").is_empty());
}

#[test]
fn spoken_sentences_go_into_the_message_and_one_can_be_taken_back() {
    let mut desk = talk();
    write(&mut desk, "Notatka:");
    desk.send(TalkMsg::Compose(ComposeMsg::Speak));
    desk.send(TalkMsg::Compose(ComposeMsg::Said("Pierwsze.".into())));
    desk.send(TalkMsg::Compose(ComposeMsg::Said("Drugie.".into())));
    let says = |desk: &Desk<Talk>| desk.paper.attr(desk.paper.having("tv-write__area")[0], "value").to_owned();
    assert_eq!(says(&desk), "Notatka: Pierwsze. Drugie.");
    desk.send(TalkMsg::Compose(ComposeMsg::Voice(VoiceMsg::Undo)));
    assert_eq!(says(&desk), "Notatka: Pierwsze.");
    key(&mut desk, "Enter", false);
    assert_eq!(desk.told, ["speak", "hush", "say"], "sending ends the listening");
}

#[test]
fn a_long_conversation_shows_its_end_first() {
    let mut talk = Talk::new("Ja", "Asystent", Locale::new("pl"));
    for at in 0..100 {
        talk = talk.said(at % 2 == 0, None, &format!("wiadomość {at}"), |own| own);
    }
    let mut desk = Desk::new(talk);
    assert_eq!(desk.paper.having("tv-said").len(), 40);
    let all = desk.paper.having("tv-talk__all")[0];
    desk.event(all, On::Scroll, Event { y: 900.0, dy: 600.0, ..Event::default() });
    assert_eq!(desk.paper.having("tv-talk__end").iter().filter(|id| desk.paper.has(**id, "is-on")).count(), 1);
    desk.event(all, On::Scroll, Event { y: 100.0, dy: 2000.0, ..Event::default() });
    assert_eq!(desk.paper.having("tv-said").len(), 80);
}

#[test]
fn what_a_model_thought_is_folded_and_is_not_copied() {
    let mut desk = talk();
    write(&mut desk, "Ile?");
    key(&mut desk, "Enter", false);
    let answer = desk.control.writing().expect("an answer");
    desk.send(TalkMsg::More(answer, "<think>Najpierw **policzę".into()));
    // Until it is closed nobody knows where the answer begins.
    assert_eq!(desk.words("tv-thought").len(), 1);
    assert!(desk.words("tv-p").iter().all(|says| !says.contains("<think>")), "{:?}", desk.words("tv-p"));
    desk.send(TalkMsg::More(answer, "** wiersze.</think>\n\nByło 12.".into()));
    desk.send(TalkMsg::Over(answer, End::Done));
    assert_eq!(desk.words("tv-p").last().map(String::as_str), Some("Było 12."));
    desk.send(TalkMsg::Copy(answer));
    assert_eq!(desk.copied, ["Było 12."]);
    // A model that begins to think without saying so.
    assert!(matches!(&read("liczę\n</think>\nDwa", false)[..], [Block::Thought(own), Block::Words(_)] if &**own == "liczę"));
}

#[test]
fn a_led_conversation_shows_what_its_owner_gives_and_tells_what_was_pressed() {
    let mut desk = Desk::new(Talk::new("AK", "TentaFlow", Locale::new("pl")).led().offers(vec![Offer::new("mail", "List", "Napisz list"), Offer::new("agents", "Agenci", "Pokaż agentów").does("agents")]));
    let offers = desk.paper.having("tv-start");
    // An offer of words is only written down; whether it goes is up to the person.
    desk.press(offers[0]);
    assert_eq!(desk.control.compose.control.text(), "Napisz list");
    desk.press(offers[1]);
    write(&mut desk, "Ile?");
    key(&mut desk, "Enter", false);
    assert_eq!(desk.told, ["begin", "say"]);
    assert!(desk.paper.having("tv-said").is_empty(), "the owner puts it there");
    let mut cx = Cx::default();
    let answer = || Speech::theirs(2, "TentaFlow", 0, "Było 12").chip(Some("zap"), Tone::Accent, "46,2 tok/s");
    desk.control.set(vec![Speech::mine(1, "Ty", 0, "Ile?").under("Niewysłane", vec![Act::new("send", "refresh", "Wyślij")]), answer().writes("Pytam tabelę")], &mut cx);
    desk.send(TalkMsg::Uncopied(0));
    assert_eq!(desk.words("tv-said__doing"), ["Pytam tabelę"]);
    // The owner decides when it is stopped.
    desk.send(TalkMsg::Compose(ComposeMsg::Stop));
    assert_eq!((desk.told.last(), desk.control.writing()), (Some(&"stop"), Some(2)));
    desk.control.put(
        answer()
            .aside(Aside { id: "tools".into(), title: "Narzędzia".into(), about: "".into(), text: "{}".into(), open: false })
            .remark(Remark::new(Tone::Warn, "Bez narzędzi", "").act(Act::new("ask", "refresh", "Zapytaj znowu")))
            .act(Act::new("again", "refresh", "Jeszcze raz").bare()),
    );
    desk.send(TalkMsg::Uncopied(0));
    assert_eq!(desk.words("tv-gist"), ["46,2 tok/s"]);
    let fold = desk.paper.having("tv-aside__head")[0];
    desk.press(fold);
    assert_eq!(desk.paper.attr(desk.paper.having("tv-aside__head")[0], "aria-expanded"), "true");
    for (message, id) in [(1, "send"), (2, "ask"), (2, "again")] {
        desk.send(TalkMsg::Act(message, id.into()));
        assert_eq!(desk.given.last(), Some(&("act", format!("{message}x{id}"))));
    }
    desk.control.cut(2);
    desk.send(TalkMsg::Uncopied(0));
    assert_eq!(desk.paper.having("tv-said").len(), 1);
}

#[test]
fn each_conversation_keeps_the_words_that_were_not_sent() {
    let mut desk = Desk::new(Compose::new(Locale::new("pl")).files(Wants::ends(&["pdf"])));
    desk.send(ComposeMsg::Type("do jutra".into()));
    let first = desk.control.swap(Draft::default());
    desk.send(ComposeMsg::Send);
    assert!(desk.told.is_empty(), "nothing is written here");
    assert_eq!(desk.control.text(), "");
    assert!(!first.is_empty() && desk.control.swap(first).is_empty());
    desk.send(ComposeMsg::Send);
    assert_eq!(desk.given, [("say", "do jutrax".to_owned())]);
}

// ---- the list of conversations ----------------------------------------------------

#[test]
fn conversations_stand_by_days_and_can_be_found_named_and_removed() {
    let day = 86_400_000;
    let now = 1_766_588_400_000;
    let mut desk = Desk::new(Threads::new(Locale::new("pl").now(move || now)));
    let thread = |id: &str, title: &str, days: i64, words: &str| Thread { words: words.into(), ..Thread::new(id, title, now - days * day) };
    desk.control.set(vec![thread("c", "Dawki", 40, "tomografia"), thread("a", "Grafik", 0, "dyżury"), thread("b", "Umowa", 3, "")], Some("a"));
    desk.send(ThreadsMsg::Show(false));
    assert_eq!(desk.words("tv-threads__day"), ["Dzisiaj", "Ostatnie 7 dni", "Wcześniej"]);
    assert_eq!(desk.words("tv-thread__name"), ["Grafik", "Umowa", "Dawki"]);
    assert_eq!(desk.words("tv-thread__says"), ["15:00", "niedz.", "14.11"]);
    let find = desk.paper.having("tv-field__input")[0];
    desk.type_in(find, "TOMOGR");
    assert_eq!(desk.words("tv-thread__name"), ["Dawki"], "found by what was said in it");
    desk.type_in(find, "");
    // The one that is here does not open again.
    desk.send(ThreadsMsg::Open("a".into()));
    desk.send(ThreadsMsg::Open("b".into()));
    desk.send(ThreadsMsg::More(Some("b".into())));
    desk.send(ThreadsMsg::Rename);
    desk.send(ThreadsMsg::Name("  ".into()));
    desk.send(ThreadsMsg::Named);
    desk.send(ThreadsMsg::Name(" Umowa serwisowa ".into()));
    desk.send(ThreadsMsg::Named);
    desk.send(ThreadsMsg::More(Some("c".into())));
    desk.send(ThreadsMsg::Remove);
    assert_eq!(desk.given.len(), 2, "it asks first");
    desk.send(ThreadsMsg::Removed);
    assert_eq!(desk.given, [("open", "b".to_owned()), ("rename", "bxUmowa serwisowa".to_owned()), ("remove", "c".to_owned())]);
    // Where there is no room it lies over the screen and goes away by itself.
    desk.send(ThreadsMsg::Sized(390.0));
    assert!(!desk.control.is_beside() && !desk.control.is_shown());
    desk.send(ThreadsMsg::Show(true));
    assert!(desk.control.is_shown());
    desk.send(ThreadsMsg::New);
    assert!(!desk.control.is_shown());
}

struct Speeds(Vec<f64>);

impl Control for Speeds {
    type Msg = f64;

    fn view(&self) -> Node<f64> {
        let speed = Gauge { values: self.0.clone(), main: true, about: "Teraz **46**".into(), rows: vec![("Teraz".into(), "46".into())], ..Gauge::new("Szybkość", "46", "tok/s") };
        bar([speed, Gauge::new("Pierwsze słowo", "-", "")], boxed("tv-x"))
    }

    fn update(&mut self, value: f64, _: &mut Cx<f64>) {
        self.0.push(value);
    }
}

#[test]
fn a_gauge_draws_the_way_the_number_went() {
    let mut desk = Desk::new(Speeds(Vec::new()));
    assert_eq!((desk.words("tv-pace").len(), desk.paper.having("is-way").len()), (2, 0));
    for value in [40.0, 46.0, f64::from(38_u8)] {
        desk.send(value);
    }
    assert_eq!(desk.words("tv-pace__number")[0], "46");
    assert_eq!(desk.paper.having("is-way").len(), 1);
    assert_eq!(desk.words("is-strong"), ["46"]);
}

// ---- work that takes time ----------------------------------------------------------

/// Counts what comes, until it is told to stop.
#[derive(Default)]
struct Counts {
    came: Vec<u32>,
    task: Option<Task>,
}

enum CountsMsg {
    Begin,
    Came(u32),
    Stop,
}

impl Control for Counts {
    type Msg = CountsMsg;

    fn view(&self) -> Node<CountsMsg> {
        boxed("tv-x").child(crate::node::text("", self.came.len().to_string()))
    }

    fn update(&mut self, message: CountsMsg, cx: &mut Cx<CountsMsg>) {
        match message {
            CountsMsg::Begin => {
                self.task = Some(cx.run(|tell| async move {
                    for nth in 1.. {
                        tell.say(CountsMsg::Came(nth));
                        // It comes back after everybody else had a word.
                        let mut waited = false;
                        std::future::poll_fn(|_| if std::mem::replace(&mut waited, true) { std::task::Poll::Ready(()) } else { std::task::Poll::Pending }).await;
                    }
                }));
            }
            CountsMsg::Came(nth) => {
                self.came.push(nth);
                if nth == 3 {
                    self.task = None;
                }
            }
            CountsMsg::Stop => self.task = None,
        }
    }
}

struct Holds(Nested<Counts>);

impl Control for Holds {
    type Msg = CountsMsg;

    fn view(&self) -> Node<CountsMsg> {
        self.0.view(|message| message)
    }

    fn update(&mut self, message: CountsMsg, cx: &mut Cx<CountsMsg>) {
        self.0.update(message, cx, |message| message);
    }
}

#[test]
fn work_says_what_came_until_nobody_holds_it() {
    let mut desk = Desk::new(Counts::default());
    desk.send(CountsMsg::Begin);
    assert_eq!(desk.works(), 1);
    desk.settle();
    assert_eq!((desk.control.came.as_slice(), desk.works()), ([1, 2, 3].as_slice(), 0));
    // The same through a control around it, stopped before it began.
    let mut desk = Desk::new(Holds(Nested::new("counts", Counts::default())));
    desk.send(CountsMsg::Begin);
    desk.send(CountsMsg::Stop);
    desk.settle();
    assert_eq!((desk.control.0.control.came.len(), desk.works()), (0, 0));
}

// ---- agents ------------------------------------------------------------------------

#[test]
fn runs_stand_under_the_one_that_asked_for_them_and_the_clock_stops_with_them() {
    let clock = Rc::new(Cell::new(100_000));
    let now = clock.clone();
    let run = |id: &str, above: Option<&str>, goes, until| Run { id: id.into(), above: above.map(Into::into), who: format!("Agent {id}").into(), goes, doing: "".into(), since: 40_000, until, tokens: 0, fixed: false, steps: Vec::new() };
    let mut desk = Desk::new(Runs::new(Locale::new("pl").now(move || now.get())).open().with(run("c", Some("b"), Goes::Works, None)).with(run("a", None, Goes::Works, None)).with(run("b", Some("a"), Goes::Done, Some(45_000))));
    assert_eq!(desk.words("tv-run__who"), ["Agent a", "Agent b", "Agent c"]);
    assert_eq!(desk.words("tv-run__facts"), ["1 min 00 s", "5 s", "1 min 00 s"]);
    clock.set(171_000);
    desk.send(RunsMsg::Tick);
    assert_eq!(desk.words("tv-run__facts"), ["2 min 11 s", "5 s", "2 min 11 s"]);
    desk.send(RunsMsg::Cancel("c".into()));
    assert_eq!(desk.told, ["cancel"]);
    for id in ["a", "c"] {
        desk.send(RunsMsg::Put(run(id, None, Goes::Stopped, Some(171_000))));
    }
    assert!(desk.control.is_quiet());
    // Two that name each other as their parents do not make it go round.
    desk.send(RunsMsg::Put(run("x", Some("y"), Goes::Works, None)));
    desk.send(RunsMsg::Put(run("y", Some("x"), Goes::Works, None)));
}
