// =============================================================================
// File: tentaflow-view/src/tests_writer.rs
// Purpose: A note written the way a hand writes it: letters, lists, tables, code,
//          going back, moving blocks, saving; and Markdown there and back.
// =============================================================================

use std::rc::Rc;

use crate::node::{Caret, Does, Event, Kind, On, Phase, Written};
use crate::paper::Desk;
use crate::voice::VoiceMsg;
use crate::writer::{marks, Block, Cells, Look, Mode, Piece, Put, Shape, Text, Writer, WriterMsg};
use crate::Locale;

struct Page {
    desk: Desk<Writer>,
}

fn at(line: usize, at: usize) -> Caret {
    Caret { line, at }
}

/// What a block is, in short: `dot1:words`, cells with `|` between them.
fn short(block: &Block) -> String {
    let kind = match &block.shape {
        Shape::Plain => "",
        Shape::Head(1) => "#",
        Shape::Head(2) => "##",
        Shape::Head(_) => "###",
        Shape::Dot => "-",
        Shape::Count => "1.",
        Shape::Task(false) => "[]",
        Shape::Task(true) => "[x]",
        Shape::Quote => ">",
        Shape::Code(language) => return format!("```{language} {}", block.texts[0].says()),
        Shape::Rule => return "---".into(),
        Shape::Table { wide, .. } => return format!("|{wide} {}", block.texts.iter().map(Text::says).collect::<Vec<_>>().join("|")),
        Shape::Picture { src, .. } => return format!("![{src}] {}", block.texts[0].says()),
    };
    let gap = if kind.is_empty() { "" } else { " " };
    format!("{}{kind}{gap}{}", "  ".repeat(block.deep.into()), block.texts[0].says())
}

impl Page {
    fn new(source: &str) -> Page {
        Page { desk: Desk::new(Writer::new(Locale::new("pl"), "", source)) }
    }

    /// Where the cursor is on the screen: what is marked begins and ends here.
    fn marked(&self) -> (Caret, Caret) {
        let body = self.desk.paper.having("tv-writer__body")[0];
        let mut ends = self.desk.paper.attr(body, "marks").split(',').map(|end| {
            let (line, letter) = end.split_once(':').expect("a line and a letter");
            at(line.parse().expect("a line"), letter.parse().expect("a letter"))
        });
        (ends.next().expect("a beginning"), ends.next().expect("an end"))
    }

    fn cursor(&self) -> Caret {
        let (from, to) = self.marked();
        assert_eq!(from, to, "something is marked");
        to
    }

    fn does(&mut self, does: Does, from: Caret, to: Caret, text: &str) {
        let body = self.desk.paper.having("tv-writer__body")[0];
        let write = Written { does, from, to, text: text.into(), blocks: Vec::new() };
        assert!(self.desk.event(body, On::Write, Event { write: Some(write), phase: Phase::End, ..Event::default() }));
    }

    fn go(&mut self, from: Caret, to: Caret) {
        self.does(Does::Go, from, to, "");
    }

    /// Types as fingers do; a new line is Enter.
    fn types(&mut self, says: &str) {
        for letter in says.chars() {
            let (from, to) = self.marked();
            match letter {
                '\n' => self.does(Does::Break, from.min(to), from.max(to), ""),
                letter => self.does(Does::Type, from.min(to), from.max(to), &letter.to_string()),
            }
        }
    }

    fn backspace(&mut self) {
        let (from, to) = self.marked();
        match (from != to, to.at) {
            (true, _) => self.does(Does::Erase, from.min(to), from.max(to), ""),
            (false, 0) => self.does(Does::Back, to, to, ""),
            (false, letter) => self.does(Does::Erase, at(to.line, letter - 1), to, ""),
        }
    }

    fn key(&mut self, name: &str) -> bool {
        self.press(Event { text: name.into(), ..Event::default() })
    }

    fn command(&mut self, name: &str) -> bool {
        self.press(Event { text: name.into(), command: true, ..Event::default() })
    }

    fn press(&mut self, event: Event) -> bool {
        let body = self.desk.paper.having("tv-writer__body")[0];
        self.desk.event(body, On::Key, event)
    }

    fn tells(&mut self, message: WriterMsg) {
        self.desk.send(message);
    }

    fn blocks(&self) -> Vec<Block> {
        self.desk.control.blocks().iter().map(|block| Block::clone(block)).collect()
    }

    fn short(&self) -> Vec<String> {
        self.blocks().iter().map(short).collect()
    }

    fn is(&self, blocks: &[&str]) {
        assert_eq!(self.short(), blocks);
    }
}

#[test]
fn letters_go_where_the_cursor_is() {
    let mut page = Page::new("");
    page.types("Zażółć gęślą\njaźń");
    page.is(&["Zażółć gęślą", "jaźń"]);
    assert_eq!(page.cursor(), at(1, 4));
    page.go(at(0, 6), at(0, 6));
    page.types(" to");
    page.is(&["Zażółć to gęślą", "jaźń"]);
    // Letters take the place of what is marked, also over two lines.
    page.go(at(1, 2), at(0, 7));
    page.types("i");
    page.is(&["Zażółć iźń"]);
    assert_eq!(page.cursor(), at(0, 8));
}

#[test]
fn a_mark_at_the_beginning_makes_the_line_something() {
    for (typed, is) in [
        ("# Plan", "# Plan"),
        ("## Plan", "## Plan"),
        ("### Plan", "### Plan"),
        ("- mleko", "- mleko"),
        ("* mleko", "- mleko"),
        ("1. raz", "1. raz"),
        ("[] kup", "[] kup"),
        ("- [ ] kup", "[] kup"),
        ("[x] kup", "[x] kup"),
        ("> mówią", "> mówią"),
        ("```sql select", "```sql select"),
        // Not a mark in the middle of a sentence.
        ("a - b # c", "a - b # c"),
        ("#plan", "#plan"),
    ] {
        let mut page = Page::new("");
        page.types(typed);
        assert_eq!(page.short()[0], is, "{typed}");
    }
    // Going back once brings the letters that were typed.
    let mut page = Page::new("");
    page.types("# ");
    page.is(&["# "]);
    page.tells(WriterMsg::Undo);
    page.is(&["# "]);
    assert_eq!(page.blocks()[0].shape, Shape::Plain);
    assert_eq!(page.cursor(), at(0, 2));
}

#[test]
fn a_line_across() {
    let mut page = Page::new("");
    page.types("nad\n---");
    page.is(&["nad", "---", ""]);
    assert_eq!(page.cursor(), at(1, 0));
    page.types("pod");
    page.is(&["nad", "---", "pod"]);
    page.go(at(1, 0), at(1, 0));
    page.backspace();
    page.is(&["nad", "pod"]);
}

#[test]
fn looks_while_typing_and_out_of_them() {
    let mut page = Page::new("");
    page.types("to **mocne** i `kod` oraz ~~nie~~, *tak* a_b_c x");
    let text = page.blocks()[0].texts[0].clone();
    let looks: Vec<(&str, Look)> = text.pieces().iter().map(|piece| (piece.text.as_str(), piece.look)).collect();
    let plain = Look::default();
    assert_eq!(looks, [("to ", plain), ("mocne", Look::STRONG), (" i ", plain), ("kod", Look::CODE), (" oraz ", plain), ("nie", Look::GONE), (", ", plain), ("tak", Look::SOFT), (" a_b_c x", plain)]);
    // Stars in a code are stars.
    let mut page = Page::new("");
    page.types("```\n**x**");
    page.is(&["``` **x**", ""]);
}

#[test]
fn a_look_can_be_taken_before_typing() {
    let mut page = Page::new("raz dwa");
    page.go(at(0, 7), at(0, 7));
    page.command("b");
    page.types(" trzy");
    page.command("b");
    page.types(" x");
    assert_eq!(marks::write(&page.blocks()), "raz dwa **trzy** x");
    // The whole of what is marked, and back.
    page.go(at(0, 0), at(0, 3));
    page.command("i");
    assert_eq!(marks::write(&page.blocks()), "_raz_ dwa **trzy** x");
    assert_eq!(page.marked(), (at(0, 0), at(0, 3)));
    page.command("i");
    assert_eq!(marks::write(&page.blocks()), "raz dwa **trzy** x");
}

#[test]
fn lists_go_on_and_end() {
    let mut page = Page::new("");
    page.types("- jeden\ndwa");
    assert!(page.key("Tab"));
    page.types("\n\ntrzy\n\nkoniec");
    page.is(&["- jeden", "  - dwa", "- trzy", "koniec"]);
    // A done task is followed by one to be done.
    let mut page = Page::new("- [x] kup mleko");
    page.go(at(0, 9), at(0, 9));
    page.types("\nchleb");
    page.is(&["[x] kup mleko", "[] chleb"]);
    // Enter before the letters makes room above, and they stay what they are.
    page.go(at(0, 0), at(0, 0));
    page.types("\n");
    page.is(&["[] ", "[x] kup mleko", "[] chleb"]);
    assert_eq!(page.cursor(), at(1, 0));
}

#[test]
fn a_list_goes_no_deeper_than_it_hangs() {
    let mut page = Page::new("- a\n- b\n- c");
    page.go(at(0, 0), at(2, 1));
    page.key("Tab");
    page.is(&["- a", "  - b", "  - c"]);
    page.key("Tab");
    page.is(&["- a", "  - b", "    - c"]);
    page.press(Event { text: "Tab".into(), shift: true, ..Event::default() });
    page.press(Event { text: "Tab".into(), shift: true, ..Event::default() });
    page.is(&["- a", "- b", "- c"]);
}

#[test]
fn numbers_count_themselves() {
    let page = Page::new("1. a\n2. b\n    1. c\n    2. d\n3. e\n\nx\n\n1. f");
    let paper = &page.desk.paper;
    let numbers: Vec<&str> = paper.having("tv-bl").into_iter().filter(|id| paper.has_attr(*id, "data-number")).map(|id| paper.attr(id, "data-number")).collect();
    assert_eq!(numbers, ["1.", "2.", "1.", "2.", "3.", "1."]);
}

#[test]
fn backspace_takes_one_step_at_a_time() {
    let mut page = Page::new("raz\n\n- a\n    - b");
    page.go(at(2, 0), at(2, 0));
    page.backspace();
    page.is(&["raz", "- a", "- b"]);
    page.backspace();
    page.is(&["raz", "- a", "b"]);
    page.backspace();
    page.is(&["raz", "- ab"]);
    assert_eq!(page.cursor(), at(1, 1));
    // Delete at the end of a line takes the next one in.
    page.does(Does::Ahead, at(0, 3), at(0, 3), "");
    page.is(&["razab"]);
    // There is always a line to write in.
    page.go(at(0, 0), at(0, 5));
    page.backspace();
    page.backspace();
    page.is(&[""]);
}

#[test]
fn code_keeps_its_margin_and_has_a_way_out() {
    let mut page = Page::new("");
    page.types("```\nif a\n");
    assert!(page.key("Tab"));
    page.types("b\nc");
    page.is(&["``` if a\n    b\n    c", ""]);
    page.types("\n");
    // Letters of the margin go first.
    for _ in 0..4 {
        page.backspace();
    }
    page.types("\n\nza kodem");
    page.is(&["``` if a\n    b\n    c\n", "za kodem"]);
}

#[test]
fn a_table_is_walked_with_tab() {
    let mut page = Page::new("");
    page.tells(WriterMsg::Put(Put::Table));
    page.is(&["|3 ||||||||", ""]);
    assert_eq!(page.cursor(), at(0, 0));
    page.types("a");
    page.key("Tab");
    page.types("b");
    page.is(&["|3 a|b|||||||", ""]);
    // What is in the next cell is marked, so typing takes its place.
    page.press(Event { text: "Tab".into(), shift: true, ..Event::default() });
    assert_eq!(page.marked(), (at(0, 0), at(0, 1)));
    // The last cell makes one more row.
    page.go(at(8, 0), at(8, 0));
    page.key("Tab");
    page.is(&["|3 a|b||||||||||", ""]);
    assert_eq!(page.cursor(), at(9, 0));
    page.tells(WriterMsg::Cells(Cells::DropRow));
    page.go(at(0, 1), at(0, 1));
    page.tells(WriterMsg::Cells(Cells::AddColumn));
    page.is(&["|4 a||b|||||||||", ""]);
    page.tells(WriterMsg::Cells(Cells::DropColumn));
    page.tells(WriterMsg::Cells(Cells::DropColumn));
    page.is(&["|2 a|||||", ""]);
    page.tells(WriterMsg::Cells(Cells::DropColumn));
    page.tells(WriterMsg::Cells(Cells::DropColumn));
    page.is(&[""]);
}

#[test]
fn a_table_does_not_fall_apart() {
    let table = "przed\n\n| a | b |\n| --- | --- |\n| c | d |\n\npo";
    let mut page = Page::new(table);
    page.is(&["przed", "|2 a|b|c|d", "po"]);
    // Marked from a line above to a cell: the cells before it are emptied.
    page.go(at(0, 2), at(3, 1));
    page.backspace();
    page.is(&["pr", "|2 |||d", "po"]);
    page.tells(WriterMsg::Undo);
    page.is(&["przed", "|2 a|b|c|d", "po"]);
    // Backspace behind a table does not eat it.
    page.go(at(5, 0), at(5, 0));
    page.backspace();
    page.is(&["przed", "|2 a|b|c|d", "po"]);
    assert_eq!(page.cursor(), at(4, 1));
    page.go(at(4, 1), at(4, 1));
    page.does(Does::Paste, at(4, 1), at(4, 1), "- x\n- y");
    page.is(&["przed", "|2 a|b|c|dx\ny", "po"]);
}

#[test]
fn the_list_for_a_slash() {
    let mut page = Page::new("");
    page.types("/");
    assert_eq!(page.desk.words("tv-item__label").len(), 12);
    page.types("zad");
    assert_eq!(page.desk.words("tv-item__label"), ["Lista zadań"]);
    page.does(Does::Break, at(0, 4), at(0, 4), "");
    page.is(&["[] "]);
    page.types("kup\n\n/");
    page.key("ArrowDown");
    page.key("Enter");
    page.is(&["[] kup", "# "]);
    // It goes away with the letters, or with Escape, and with a space.
    for how in 0..3 {
        let mut page = Page::new("");
        page.types("/x");
        match how {
            0 => {
                page.backspace();
                page.backspace();
            }
            1 => assert!(page.key("Escape")),
            _ => page.types(" "),
        }
        assert!(page.desk.words("tv-item__label").is_empty(), "{how}");
    }
    // A date is not a question.
    let mut page = Page::new("");
    page.types("24/12");
    assert!(page.desk.words("tv-item__label").is_empty());
}

#[test]
fn links() {
    let mut page = Page::new("");
    page.types("zobacz plan");
    page.go(at(0, 7), at(0, 11));
    page.command("k");
    page.tells(WriterMsg::Address("nerw.pl/plan".into()));
    page.tells(WriterMsg::LinkDone);
    assert_eq!(marks::write(&page.blocks()), "zobacz [plan](https://nerw.pl/plan)");
    // What is typed behind a link is not a part of it, and what is typed in it is.
    page.types(" jutro");
    page.go(at(0, 9), at(0, 9));
    page.types("x");
    assert_eq!(marks::write(&page.blocks()), "zobacz [plxan](https://nerw.pl/plan) jutro");
    page.tells(WriterMsg::LinkOff);
    assert_eq!(marks::write(&page.blocks()), "zobacz plxan jutro");
    // An address typed or pasted.
    let mut page = Page::new("");
    page.types("na https://a.example/b, ");
    assert_eq!(marks::write(&page.blocks()), "na [https://a.example/b](https://a.example/b), ");
    // Only what is safe to open.
    for bad in ["javascript:alert(1)", "", "plan", "a b.pl", "https://", ".pl"] {
        let mut page = Page::new("x");
        page.go(at(0, 0), at(0, 1));
        page.tells(WriterMsg::Link);
        page.tells(WriterMsg::Address(bad.into()));
        page.tells(WriterMsg::LinkDone);
        assert_eq!(page.blocks()[0].texts[0].pieces()[0].link, None, "{bad}");
    }
}

#[test]
fn pasting() {
    let mut page = Page::new("ab");
    page.does(Does::Paste, at(0, 1), at(0, 1), "# Plan\n\n- raz\n- dwa");
    page.is(&["a", "# Plan", "- raz", "- dwab"]);
    assert_eq!(page.cursor(), at(3, 3));
    page.does(Does::Paste, at(0, 0), at(0, 1), "jedno zdanie");
    page.is(&["jedno zdanie", "# Plan", "- raz", "- dwab"]);
    // Taken from here and put back it is the same.
    let mut page = Page::new("# Plan\n\n- **raz** i ==dwa==\n    - trzy\n\n| a | b |\n| --- | --- |\n| 1 | 2 |\n\nkoniec");
    let had = page.short();
    let end = at(7, 6);
    page.does(Does::Copy, at(0, 0), end, "");
    let marks = page.desk.copied.pop().expect("it was copied");
    page.does(Does::Cut, at(0, 0), end, "");
    page.does(Does::Paste, at(0, 0), at(0, 0), &marks);
    assert_eq!(page.short(), had);
}

// A clipboard with nothing on it once took the first line away, and the note with it.
#[test]
fn pasting_nothing() {
    let mut page = Page::new("");
    page.does(Does::Paste, at(0, 0), at(0, 0), "");
    page.is(&[""]);
    page.types("raz dwa");
    page.does(Does::Paste, at(0, 0), at(0, 3), "");
    page.is(&["raz dwa"]);
    page.does(Does::Paste, at(0, 3), at(0, 3), "  \n");
    page.is(&["raz    dwa"]);
    assert_eq!(page.cursor(), at(0, 6));
}

#[test]
fn erasing_nothing_is_no_step_back() {
    let mut page = Page::new("");
    page.types("raz");
    page.does(Does::Erase, at(0, 0), at(0, 3), "");
    page.does(Does::Back, at(0, 0), at(0, 0), "");
    page.does(Does::Ahead, at(0, 0), at(0, 0), "");
    page.is(&[""]);
    page.command("z");
    page.is(&["raz"]);
    // What can be brought forward is still there.
    page.does(Does::Back, at(0, 0), at(0, 0), "");
    page.tells(WriterMsg::Redo);
    page.is(&[""]);
}

#[test]
fn going_back_takes_words_not_letters() {
    let mut page = Page::new("");
    page.types("raz dwa trzy");
    page.command("z");
    page.is(&["raz dwa "]);
    page.command("z");
    page.is(&["raz "]);
    page.tells(WriterMsg::Redo);
    page.is(&["raz dwa "]);
    page.types("x");
    page.tells(WriterMsg::Redo);
    page.is(&["raz dwa x"]);
    // Erasing letter by letter is one thing.
    for _ in 0..5 {
        page.backspace();
    }
    page.is(&["raz "]);
    page.tells(WriterMsg::Undo);
    page.is(&["raz dwa x"]);
    // A place that was chosen in between ends the word.
    page.go(at(0, 0), at(0, 0));
    page.types("a");
    page.go(at(0, 5), at(0, 5));
    page.types("b");
    page.command("z");
    page.is(&["araz dwa x"]);
}

#[test]
fn blocks_are_moved_and_the_cursor_with_them() {
    let mut page = Page::new("raz\n\ndwa\n\ntrzy");
    page.go(at(2, 1), at(2, 1));
    assert!(page.press(Event { text: "ArrowUp".into(), alt: true, shift: true, ..Event::default() }));
    page.desk.wait();
    page.is(&["raz", "trzy", "dwa"]);
    assert_eq!(page.cursor(), at(1, 1));
    let ids: Vec<u64> = page.blocks().iter().map(|block| block.id).collect();
    // Held in the hand and let go over the first one.
    page.tells(WriterMsg::Pick(ids[2], Phase::Start, 0.0, 0.0));
    page.tells(WriterMsg::Over(Some(0)));
    assert_eq!(page.desk.paper.having("is-under-line").len() + page.desk.paper.having("is-over-line").len(), 1);
    page.tells(WriterMsg::Pick(ids[2], Phase::End, 0.0, 0.0));
    page.is(&["dwa", "raz", "trzy"]);
    // Let go outside, nothing happens.
    page.tells(WriterMsg::Pick(ids[2], Phase::Start, 0.0, 0.0));
    page.tells(WriterMsg::Over(Some(3)));
    page.tells(WriterMsg::Pick(ids[2], Phase::Cancel, 0.0, 0.0));
    page.is(&["dwa", "raz", "trzy"]);
    page.tells(WriterMsg::Double(ids[2]));
    page.is(&["dwa", "dwa", "raz", "trzy"]);
    page.tells(WriterMsg::Remove(ids[2]));
    page.is(&["dwa", "raz", "trzy"]);
    // The last one goes too, and a line stays.
    let mut page = Page::new("raz");
    let id = page.blocks()[0].id;
    page.tells(WriterMsg::Remove(id));
    page.is(&[""]);
}

#[test]
fn saved_when_the_hand_rests() {
    let mut page = Page::new("");
    let kept = |page: &Page| page.desk.words("tv-kept").join("");
    assert_eq!(kept(&page), "");
    page.types("ab");
    assert!(kept(&page).contains("Niezapisane"));
    assert_eq!(page.desk.later.len(), 1, "one clock is enough");
    // Somebody writes on, so it waits once more.
    page.types("c");
    page.desk.wait();
    page.desk.wait();
    assert_eq!(page.desk.told, ["save"]);
    assert!(kept(&page).contains("Zapisuję"));
    page.tells(WriterMsg::Saved(Ok(())));
    assert!(kept(&page).contains("Zapisane"));
    // An answer about an older state says nothing about this one.
    page.types("d");
    page.desk.wait();
    page.types("e");
    page.tells(WriterMsg::Saved(Ok(())));
    assert!(kept(&page).contains("Niezapisane"));
    page.desk.wait();
    page.tells(WriterMsg::Saved(Err("Serwer nie odpowiada.".into())));
    assert!(kept(&page).contains("Nie zapisano"));
    let again = page.desk.says("tv-btn", "Spróbuj ponownie");
    page.desk.press(again);
    assert_eq!(page.desk.told, ["save", "save", "save", "save"]);
}

#[test]
fn as_marks_and_back() {
    let mut page = Page::new("# Plan\n\nraz");
    page.tells(WriterMsg::Mode(Mode::Marks));
    assert_eq!(page.desk.control.source(), "# Plan\n\nraz");
    page.tells(WriterMsg::Mode(Mode::Write));
    page.tells(WriterMsg::Undo);
    page.is(&["# Plan", "raz"]);
    page.tells(WriterMsg::Mode(Mode::Marks));
    page.tells(WriterMsg::Source("# Plan\n\n- dwa".into()));
    assert_eq!(page.desk.control.source(), "# Plan\n\n- dwa");
    page.tells(WriterMsg::Mode(Mode::Read));
    page.is(&["# Plan", "- dwa"]);
    // Nobody writes in what is only read.
    page.types("x");
    page.is(&["# Plan", "- dwa"]);
    page.tells(WriterMsg::Mode(Mode::Write));
    page.tells(WriterMsg::Undo);
    page.is(&["# Plan", "raz"]);
}

#[test]
fn spoken_sentences_can_be_taken_back() {
    let mut page = Page::new("raz.");
    page.go(at(0, 4), at(0, 4));
    page.tells(WriterMsg::Speak);
    page.tells(WriterMsg::Said("Dwa.".into()));
    page.tells(WriterMsg::Said("Trzy.".into()));
    page.is(&["raz. Dwa. Trzy."]);
    page.tells(WriterMsg::Voice(VoiceMsg::Undo));
    page.is(&["raz. Dwa."]);
    // A hand between them, and the voice takes nothing of it.
    page.types("!");
    page.tells(WriterMsg::Voice(VoiceMsg::Undo));
    page.is(&["raz. Dwa.!"]);
    // Marks have no cursor for a voice.
    page.tells(WriterMsg::Mode(Mode::Marks));
    assert_eq!(page.desk.told.last(), Some(&"hush"));
}

#[test]
fn a_line_written_by_a_keyboard_on_the_screen() {
    let mut page = Page::new("mam kota");
    let body = page.desk.paper.having("tv-writer__body")[0];
    let line = |page: &mut Page, says: &str, letter: usize| {
        let write = Written { does: Does::Line, from: at(0, letter), to: at(0, letter), text: says.into(), blocks: Vec::new() };
        page.desk.event(body, On::Write, Event { write: Some(write), ..Event::default() });
    };
    line(&mut page, "mam psa", 7);
    page.is(&["mam psa"]);
    assert_eq!(page.cursor(), at(0, 7));
    line(&mut page, "mam i psa", 5);
    page.is(&["mam i psa"]);
    assert_eq!(page.cursor(), at(0, 5));
    line(&mut page, "mam psa", 3);
    page.is(&["mam psa"]);
    page.tells(WriterMsg::Undo);
    page.is(&["mam i psa"]);
}

#[test]
fn a_picture_from_another_place_is_not_asked_for() {
    let page = Page::new("![x](https://śledzi.example/p.png)\n\n![rtg](/pliki/7)\n\n![y](//a.example/b)\n\nkoniec");
    let pictures: Vec<String> = page.short().into_iter().filter(|block| block.starts_with('!')).collect();
    assert_eq!(pictures, ["![/pliki/7] rtg"]);
}

#[test]
fn a_letter_touches_little() {
    let long: String = (0..400).map(|nth| format!("Akapit numer {nth} z **mocnym** słowem.\n\n")).collect();
    let mut page = Page::new(&long);
    page.go(at(200, 3), at(200, 3));
    let had = page.desk.control.blocks().to_vec();
    page.desk.paper.touched = 0;
    page.types("x");
    assert!(page.desk.paper.touched < 40, "{}", page.desk.paper.touched);
    let same = had.iter().zip(page.desk.control.blocks()).filter(|(a, b)| Rc::ptr_eq(a, b)).count();
    assert_eq!(same, 399);
}

/// Numbers that look random and are the same every time.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % sides
    }

    fn text(&mut self) -> Text {
        const WORDS: [&str; 31] = ["plan", "ż", "*", "**", "_", "a_b", "`", "~~", "==", "|", "[x]", "(y)", "<b>", "&amp;", "\\", "#", "1.", "-", ">", "!", "http://a.pl", "+", "<u>", "</mark>", "a==b", "x~", "=", "<br>", "&nbsp;", "](", "~"];
        let mut text = Text::default();
        for nth in 0..1 + self.roll(5) {
            let mut look = Look::default();
            for own in [Look::STRONG, Look::SOFT, Look::UNDER, Look::GONE, Look::LIT] {
                look = look.with(own, self.roll(6) == 0);
            }
            look = look.with(Look::CODE, self.roll(12) == 0);
            let link = (self.roll(9) == 0).then(|| "https://a.example/b?c=(d)".into());
            let word = WORDS[self.roll(WORDS.len())];
            text.push(Piece { text: if nth > 0 { " ".into() } else { String::new() }, look: Look::default(), link: None });
            text.push(Piece { text: word.into(), look, link });
        }
        text
    }

    fn block(&mut self, deep: u8) -> Block {
        let text = self.text();
        let shape = match self.roll(12) {
            0..=2 => Shape::Plain,
            3 => Shape::Head(1 + self.roll(3) as u8),
            4 | 5 => Shape::Dot,
            6 => Shape::Count,
            7 => Shape::Task(self.roll(2) == 0),
            8 => Shape::Quote,
            9 => return Block::new(Shape::Code("sql".into()), Text::plain(&format!("{}\n  {}", text.says(), self.text().says()))),
            10 => return Block { texts: (0..4).map(|_| self.text()).collect(), ..Block::table(2, 2) },
            _ => return Block::new(Shape::Rule, Text::default()),
        };
        let deep = if shape.is_list() { self.roll(usize::from(deep) + 1) as u8 } else { 0 };
        Block { deep, ..Block::new(shape, text) }
    }
}

#[test]
fn marks_there_and_back_say_the_same() {
    let mut dice = Dice(7);
    for round in 0..4000 {
        let mut blocks: Vec<Block> = Vec::new();
        for _ in 0..1 + dice.roll(6) {
            let deep = blocks.last().filter(|last| last.shape.is_list()).map_or(0, |last| (last.deep + 1).min(4));
            let next = dice.block(deep);
            blocks.push(next);
        }
        let says = marks::write(&blocks);
        let back = marks::read(&says);
        assert_eq!(back.iter().map(short).collect::<Vec<_>>(), blocks.iter().map(short).collect::<Vec<_>>(), "{round}\n{says}");
        // Letters look the same; a gap between two words has no look of its own.
        let letters = |blocks: &[Block]| {
            let texts = blocks.iter().flat_map(|block| &block.texts).flat_map(|text| text.pieces());
            let all = texts.flat_map(|piece| piece.text.chars().map(|letter| (letter, piece.look, piece.link.as_ref().map(|link| link.replace("%28", "(").replace("%29", ")")))));
            all.map(|(letter, look, link)| if letter == ' ' { (letter, Look::default(), None) } else { (letter, look, link) }).collect::<Vec<_>>()
        };
        assert_eq!(letters(&back), letters(&blocks), "{round}\n{says}");
        // Saved again and again it does not change.
        let again = marks::write(&back);
        assert_eq!(marks::write(&marks::read(&again)), again, "{round}");
    }
}

#[test]
fn whatever_the_hand_does_the_note_holds() {
    let mut dice = Dice(1224);
    for round in 0..24 {
        let mut page = Page::new(if round % 2 == 0 { "" } else { "# Plan\n\n- raz\n    - dwa\n\n| a | b |\n| --- | --- |\n| c | d |\n\n```sql\nselect 1\n```\n\nkoniec" });
        let first = page.short();
        for _ in 0..80 {
            let blocks = page.blocks();
            let lines: Vec<usize> = blocks.iter().flat_map(|block| &block.texts).map(Text::len).collect();
            let place = |dice: &mut Dice| {
                let line = dice.roll(lines.len());
                at(line, dice.roll(lines[line] + 1))
            };
            let id = blocks[dice.roll(blocks.len())].id;
            match dice.roll(16) {
                0 | 1 => {
                    let (a, b) = (place(&mut dice), place(&mut dice));
                    page.go(a, b);
                }
                2 => {
                    let spot = place(&mut dice);
                    page.go(spot, spot);
                }
                3..=5 => page.types(["ab ", "- ", "# ", "/tab", "**x**", "\n", "---", "```", "> ", "[] "][dice.roll(10)]),
                6 | 7 => page.types("\n"),
                8 | 9 => page.backspace(),
                10 => {
                    let shape = [Shape::Dot, Shape::Count, Shape::Code("".into()), Shape::Quote, Shape::Head(2), Shape::Task(false)][dice.roll(6)].clone();
                    page.tells(WriterMsg::Put(if dice.roll(4) == 0 { Put::Table } else { Put::Shape(shape) }));
                }
                11 => page.tells(WriterMsg::Indent(dice.roll(3) > 0)),
                12 => page.tells(WriterMsg::Look([Look::STRONG, Look::LIT][dice.roll(2)])),
                13 => page.tells([WriterMsg::Double(id), WriterMsg::Remove(id), WriterMsg::Tick(id), WriterMsg::Stepped(id, true)][dice.roll(4)].clone()),
                14 => page.tells(WriterMsg::Cells([Cells::AddRow, Cells::AddColumn, Cells::DropRow, Cells::DropColumn, Cells::Head][dice.roll(5)])),
                _ => {
                    let (from, to) = page.marked();
                    page.does(Does::Paste, from.min(to), from.max(to), ["", " \n", "słowo", "a\n\nb", "- x\n- y", "| a | b |\n| --- | --- |\n| 1 | 2 |", "```\nx\n```"][dice.roll(7)]);
                }
            }
            let blocks = page.blocks();
            let last = blocks.last().expect("a line to write in");
            assert!(last.shape.flows() && !matches!(last.shape, Shape::Code(_)), "{:?}", page.short());
            let mut ids: Vec<u64> = blocks.iter().map(|block| block.id).collect();
            ids.sort_unstable();
            ids.dedup();
            assert_eq!(ids.len(), blocks.len(), "two blocks of one number");
            for block in &blocks {
                match &block.shape {
                    Shape::Table { wide, .. } => assert!(*wide > 0 && !block.texts.is_empty() && block.texts.len() % wide == 0),
                    Shape::Rule => assert!(block.texts.is_empty()),
                    _ => assert_eq!(block.texts.len(), 1),
                }
            }
            let (from, to) = page.marked();
            let lines: Vec<usize> = blocks.iter().flat_map(|block| &block.texts).map(Text::len).collect();
            assert!([from, to].iter().all(|spot| lines.get(spot.line).is_some_and(|long| spot.at <= *long)), "{from:?} {to:?} {:?}", page.short());
            assert_eq!(page.desk.paper.having("tv-bl").len(), blocks.len());
        }
        let now = page.short();
        let can = |page: &Page, back: bool| !page.desk.paper.has_attr(page.desk.paper.having("tv-btn")[usize::from(!back)], "disabled");
        while can(&page, true) {
            page.tells(WriterMsg::Undo);
        }
        assert_eq!(page.short(), first);
        while can(&page, false) {
            page.tells(WriterMsg::Redo);
        }
        assert_eq!(page.short(), now);
    }
}

#[test]
fn the_body_is_one_place_to_write_in() {
    let page = Page::new("raz\n\ndwa");
    let mut kinds = Vec::new();
    fn walk(node: &crate::Node<WriterMsg>, all: &mut Vec<Kind>) {
        all.push(node.kind);
        node.children.iter().for_each(|child| walk(child, all));
    }
    walk(&crate::run::Control::view(&page.desk.control), &mut kinds);
    assert_eq!(kinds.iter().filter(|kind| **kind == Kind::Writing).count(), 1);
}
