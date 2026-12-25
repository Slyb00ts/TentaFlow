// =============================================================================
// File: tentaflow-view/src/tests_editor.rs
// Purpose: Code written the way a hand writes it: margins, brackets, folding,
//          finding and replacing, going back; and how little a letter touches in a
//          file of twenty thousand lines.
// =============================================================================

use crate::data::Tone;
use crate::editor::{Editor, EditorMsg, Problem};
use crate::find::{FindMsg, How};
use crate::node::{Caret, Does, Event, On, Phase, Written};
use crate::paper::Desk;
use crate::Locale;

struct Page {
    desk: Desk<Editor>,
}

fn at(line: usize, at: usize) -> Caret {
    Caret { line, at }
}

impl Page {
    fn new(language: &str, says: &str) -> Page {
        Page::of(Editor::new(Locale::new("pl"), language, says).named("plik"))
    }

    fn of(editor: Editor) -> Page {
        let mut desk = Desk::new(editor);
        desk.send(EditorMsg::Letter(7.0, 20.0));
        desk.send(EditorMsg::Sized(700.0, 400.0));
        Page { desk }
    }

    fn lines(&self) -> u32 {
        self.desk.paper.having("tv-editor__lines")[0]
    }

    fn marked(&self) -> (Caret, Caret) {
        let mut ends = self.desk.paper.attr(self.lines(), "marks").split(',').map(|end| {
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
        let write = Written { does, from, to, text: text.into(), blocks: Vec::new() };
        let lines = self.lines();
        assert!(self.desk.event(lines, On::Write, Event { write: Some(write), phase: Phase::End, ..Event::default() }));
    }

    fn go(&mut self, from: Caret, to: Caret) {
        self.does(Does::Go, from, to, "");
    }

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

    fn press(&mut self, event: Event) -> bool {
        let lines = self.lines();
        self.desk.event(lines, On::Key, event)
    }

    fn key(&mut self, name: &str) -> bool {
        self.press(Event { text: name.into(), ..Event::default() })
    }

    fn shift(&mut self, name: &str) -> bool {
        self.press(Event { text: name.into(), shift: true, ..Event::default() })
    }

    fn alt(&mut self, name: &str) -> bool {
        self.press(Event { text: name.into(), alt: true, ..Event::default() })
    }

    fn command(&mut self, name: &str) -> bool {
        self.press(Event { text: name.into(), command: true, ..Event::default() })
    }

    fn tells(&mut self, message: EditorMsg) {
        self.desk.send(message);
    }

    fn says(&self) -> String {
        self.desk.control.text()
    }

    /// Numbers of the lines that are on the screen.
    fn numbers(&self) -> Vec<usize> {
        self.desk.words("tv-editor__number").iter().map(|own| own.parse().expect("a number")).collect()
    }

    fn y(&self, line: usize) -> String {
        let lines = self.desk.paper.having("tv-editor__line");
        let own = lines.into_iter().find(|own| self.desk.paper.attr(*own, "line") == line.to_string()).expect("a line that is drawn");
        self.desk.paper.words_of_place(own, "--y").to_owned()
    }

    fn all(&self, class: &str) -> Vec<String> {
        self.desk.words(class)
    }
}

#[test]
fn letters_and_lines() {
    let mut page = Page::new("text", "");
    page.types("Zażółć\ngęślą");
    assert_eq!(page.says(), "Zażółć\ngęślą");
    assert_eq!(page.cursor(), at(1, 5));
    page.go(at(0, 3), at(1, 2));
    page.types("x");
    assert_eq!(page.says(), "Zażxślą");
    page.backspace();
    assert_eq!((page.says(), page.cursor()), ("Zażślą".into(), at(0, 3)));
    page.go(at(0, 0), at(0, 0));
    page.types("a\n");
    page.backspace();
    assert_eq!((page.says(), page.cursor()), ("aZażślą".into(), at(0, 1)));
}

#[test]
fn a_new_line_begins_where_it_should() {
    let mut page = Page::new("python", "def a():");
    page.go(at(0, 8), at(0, 8));
    page.types("\nfor b in c:\nd(b)\ne");
    assert_eq!(page.says(), "def a():\n    for b in c:\n        d(b)\n        e");
    // One press takes the whole step away, not one gap.
    page.backspace();
    page.backspace();
    assert_eq!(page.says(), "def a():\n    for b in c:\n        d(b)\n    ");
    // The letter behind the cursor goes alone, also in the margin.
    page.go(at(1, 0), at(1, 0));
    page.does(Does::Erase, at(1, 0), at(1, 1), "");
    assert_eq!(page.says(), "def a():\n   for b in c:\n        d(b)\n    ");
    // Between brackets there are three lines, and the closing one goes back.
    let mut page = Page::new("js", "");
    page.types("a = {");
    assert_eq!(page.says(), "a = {}");
    page.types("\nb");
    assert_eq!((page.says(), page.cursor()), ("a = {\n  b\n}".into(), at(1, 3)));
    let mut page = Page::new("js", "if (a) {\n  b\n  ");
    page.go(at(2, 2), at(2, 2));
    page.types("}");
    assert_eq!(page.says(), "if (a) {\n  b\n}");
    // Tabs stay tabs.
    let mut page = Page::new("js", "a {\n\tb {");
    page.go(at(1, 4), at(1, 4));
    page.types("\nc");
    assert_eq!(page.says(), "a {\n\tb {\n\t\tc");
}

#[test]
fn what_opens_is_closed() {
    let mut page = Page::new("python", "");
    page.types("print(\"a\")");
    assert_eq!((page.says(), page.cursor()), ("print(\"a\")".into(), at(0, 10)));
    // Both go when nothing is between them.
    page.types("(");
    assert_eq!(page.says(), "print(\"a\")()");
    page.backspace();
    assert_eq!(page.says(), "print(\"a\")");
    // In front of a word nothing is added, and an apostrophe in a word is only itself.
    page.go(at(0, 0), at(0, 0));
    page.types("(");
    assert_eq!(page.says(), "(print(\"a\")");
    let mut page = Page::new("python", "");
    page.types("# don't");
    assert_eq!(page.says(), "# don't");
    // What is marked is put inside, and stays marked.
    let mut page = Page::new("python", "a b c");
    page.go(at(0, 2), at(0, 3));
    page.types("[");
    assert_eq!((page.says(), page.marked()), ("a [b] c".into(), (at(0, 3), at(0, 4))));
    // Plain text is left alone.
    let mut page = Page::new("text", "");
    page.types("(a");
    assert_eq!(page.says(), "(a");
}

#[test]
fn the_other_bracket_is_shown() {
    let mut page = Page::new("python", "a = [\n  (1, \")\"),\n]\n# (");
    page.go(at(0, 5), at(0, 5));
    assert_eq!(page.all("is-pair"), ["[", "]"]);
    page.go(at(1, 2), at(1, 2));
    assert_eq!(page.all("is-pair"), ["(", ")"], "the one in the text is not a bracket");
    page.go(at(3, 3), at(3, 3));
    assert!(page.all("is-pair").is_empty());
}

#[test]
fn steps_in_and_out() {
    let mut page = Page::new("python", "a\nb\n\nc");
    page.go(at(0, 1), at(0, 1));
    page.key("Tab");
    assert_eq!(page.says(), "a   \nb\n\nc", "to the next stop");
    page.tells(EditorMsg::Undo);
    page.go(at(0, 0), at(3, 1));
    page.key("Tab");
    assert_eq!(page.says(), "    a\n    b\n\n    c");
    assert_eq!(page.marked(), (at(0, 0), at(3, 5)));
    page.shift("Tab");
    assert_eq!(page.says(), "a\nb\n\nc");
    // Escape and then Tab leaves; the next key brings Tab back.
    page.go(at(0, 0), at(0, 0));
    page.key("Escape");
    assert!(!page.key("Tab"), "the browser takes it");
    page.key("ArrowDown");
    assert!(page.key("Tab"));
}

#[test]
fn remarks() {
    let source = "def a():\n    b\n\n    c";
    let mut page = Page::new("python", source);
    page.go(at(1, 2), at(3, 5));
    page.command("/");
    assert_eq!(page.says(), "def a():\n    # b\n\n    # c");
    page.command("/");
    assert_eq!(page.says(), source);
    // Where there is no other way, around the line.
    let mut page = Page::new("html", "<a>");
    page.command("/");
    assert_eq!(page.says(), "<!-- <a> -->");
    page.command("/");
    assert_eq!(page.says(), "<a>");
}

#[test]
fn whole_lines_go_up_and_down() {
    let mut page = Page::new("text", "a\nb\nc");
    page.go(at(1, 1), at(1, 1));
    page.alt("ArrowUp");
    assert_eq!((page.says(), page.cursor()), ("b\na\nc".into(), at(0, 1)));
    page.alt("ArrowUp");
    assert_eq!(page.says(), "b\na\nc", "there is nothing above");
    page.alt("ArrowDown");
    page.alt("ArrowDown");
    assert_eq!((page.says(), page.cursor()), ("a\nc\nb".into(), at(2, 1)));
    page.press(Event { text: "ArrowDown".into(), alt: true, shift: true, ..Event::default() });
    assert_eq!((page.says(), page.cursor()), ("a\nc\nb\nb".into(), at(3, 1)));
    page.press(Event { text: "k".into(), command: true, shift: true, ..Event::default() });
    assert_eq!((page.says(), page.cursor()), ("a\nc\nb".into(), at(2, 1)));
    page.command("Enter");
    page.types("d");
    assert_eq!(page.says(), "a\nc\nb\nd");
    page.go(at(0, 0), at(3, 1));
    page.press(Event { text: "k".into(), command: true, shift: true, ..Event::default() });
    assert_eq!((page.says(), page.cursor()), ("".into(), at(0, 0)));
}

// Safari marks a name with its table and dot as one word.
#[test]
fn pressed_twice_marks_the_word_under_the_pointer() {
    let mut page = Page::new("sql", "from onkologia.badania_tk b");
    let twice = |page: &mut Page, on: usize, saw: (usize, usize)| {
        page.go(at(0, on), at(0, on));
        page.go(at(0, saw.0), at(0, saw.1));
        page.tells(EditorMsg::Word);
        let (from, to) = page.marked();
        (from.at, to.at)
    };
    assert_eq!(twice(&mut page, 8, (5, 25)), (5, 14));
    assert_eq!(twice(&mut page, 17, (5, 25)), (15, 25), "the other half");
    assert_eq!(twice(&mut page, 5, (5, 14)), (5, 14), "at its first letter, and marked well already");
    assert_eq!(twice(&mut page, 4, (4, 5)), (0, 4), "between a word and a space");
    // What was marked otherwise since stays as it is.
    page.go(at(0, 26), at(0, 26));
    page.go(at(0, 0), at(0, 4));
    page.tells(EditorMsg::Word);
    assert_eq!(page.marked(), (at(0, 0), at(0, 4)));
}

#[test]
fn going_back_takes_words_not_letters() {
    let mut page = Page::new("text", "");
    page.types("raz dwa trzy");
    page.tells(EditorMsg::Undo);
    assert_eq!(page.says(), "raz dwa ");
    page.tells(EditorMsg::Undo);
    page.tells(EditorMsg::Redo);
    assert_eq!((page.says(), page.cursor()), ("raz dwa ".into(), at(0, 8)));
    // Something new forgets what could be brought forward.
    page.types("x");
    page.tells(EditorMsg::Redo);
    assert_eq!(page.says(), "raz dwa x");
    for _ in 0..9 {
        page.tells(EditorMsg::Undo);
    }
    assert_eq!(page.says(), "");
    assert!(!page.desk.control.is_changed());
}

#[test]
fn saving() {
    let mut page = Page::new("text", "a");
    assert!(page.all("tv-editor__changed").is_empty());
    page.types("b");
    assert!(page.desk.control.is_changed());
    assert_eq!(page.desk.paper.having("tv-editor__changed").len(), 1);
    page.command("s");
    assert_eq!(page.desk.told, ["save"]);
    page.tells(EditorMsg::Saved(Ok(())));
    assert!(!page.desk.control.is_changed());
    // Back to before the saving is a change again, and forward is not.
    page.tells(EditorMsg::Undo);
    assert!(page.desk.control.is_changed());
    page.tells(EditorMsg::Redo);
    assert!(!page.desk.control.is_changed());
    // What was written while it was being saved is not safe.
    page.command("s");
    page.types("c");
    page.tells(EditorMsg::Saved(Ok(())));
    assert!(page.desk.control.is_changed());
    page.command("s");
    page.tells(EditorMsg::Saved(Err("Brak miejsca".into())));
    assert!(page.all("tv-kept")[0].contains("Brak miejsca"), "{:?}", page.all("tv-kept"));
}

const TREE: &str = "a:\n  b: 1\n  c:\n    d: 2\n\n    e: 3\nf: 4\n";

#[test]
fn folding() {
    let mut page = Page::new("yaml", TREE);
    assert_eq!(page.numbers(), [1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(page.desk.paper.having("tv-editor__fold").len(), 2);
    page.go(at(3, 4), at(3, 4));
    page.tells(EditorMsg::Fold(2));
    assert_eq!(page.numbers(), [1, 2, 3, 7, 8]);
    assert_eq!(page.y(6), "60px");
    assert_eq!(page.cursor(), at(2, 4), "the cursor is not left where it cannot be seen");
    // Down goes over what is folded; a line written above moves the fold.
    page.key("ArrowDown");
    assert_eq!(page.cursor().line, 6);
    page.go(at(0, 2), at(0, 2));
    page.types("\n");
    assert_eq!(page.numbers(), [1, 2, 3, 4, 8, 9]);
    // Whoever goes inside sees it.
    page.tells(EditorMsg::Line(6));
    assert_eq!(page.numbers(), [1, 2, 3, 4, 5, 6, 7, 8, 9]);
    page.tells(EditorMsg::Undo);
    page.tells(EditorMsg::FoldAll(true));
    assert_eq!(page.numbers(), [1, 7, 8]);
    page.tells(EditorMsg::FoldAll(false));
    assert_eq!(page.numbers().len(), 8);
}

#[test]
fn finding() {
    let mut page = Page::new("text", "Ala ma kota\nkot ma Alę\nala");
    page.go(at(0, 0), at(0, 0));
    page.command("f");
    page.tells(EditorMsg::Find(FindMsg::Says("al".into())));
    assert_eq!(page.all("tv-find__count"), ["1 z 3"]);
    assert_eq!(page.marked(), (at(0, 0), at(0, 2)));
    page.tells(EditorMsg::Find(FindMsg::Next { back: false }));
    page.tells(EditorMsg::Find(FindMsg::Next { back: false }));
    assert_eq!((page.marked(), page.all("tv-find__count")), ((at(2, 0), at(2, 2)), vec!["3 z 3".into()]));
    page.tells(EditorMsg::Find(FindMsg::Next { back: false }));
    assert_eq!(page.marked().0, at(0, 0), "around the end");
    page.tells(EditorMsg::Find(FindMsg::Next { back: true }));
    assert_eq!(page.marked().0, at(2, 0));
    page.tells(EditorMsg::Find(FindMsg::How(How::Exact)));
    assert_eq!(page.all("tv-find__count"), ["0 z 1"].map(|_| "1 z 1".to_owned()));
    page.tells(EditorMsg::Find(FindMsg::How(How::Exact)));
    page.tells(EditorMsg::Find(FindMsg::Says("kot".into())));
    page.tells(EditorMsg::Find(FindMsg::How(How::Whole)));
    assert_eq!((page.marked(), page.all("is-hit").len()), ((at(1, 0), at(1, 3)), 1));
    page.tells(EditorMsg::Find(FindMsg::Shut));
    assert!(page.all("is-hit").is_empty());
    page.tells(EditorMsg::Find(FindMsg::Next { back: false }));
    assert_eq!(page.all("is-hit").len(), 1, "Ctrl+G brings the last question back");
}

#[test]
fn replacing() {
    let mut page = Page::new("text", "a.b a.b\na.b");
    page.command("h");
    page.tells(EditorMsg::Find(FindMsg::Says("a.b".into())));
    page.tells(EditorMsg::Find(FindMsg::With("$1".into())));
    page.tells(EditorMsg::Find(FindMsg::Put { all: false }));
    assert_eq!(page.says(), "$1 a.b\na.b", "without a pattern a dollar is a dollar");
    assert_eq!(page.marked(), (at(0, 3), at(0, 6)), "and the next one waits");
    page.tells(EditorMsg::Find(FindMsg::Put { all: true }));
    assert_eq!(page.says(), "$1 $1\n$1");
    assert_eq!(&*page.desk.news[0], "Zamieniono: 2");
    page.tells(EditorMsg::Undo);
    assert_eq!(page.says(), "$1 a.b\na.b", "all of them come back at once");
    // Parts of a pattern.
    let mut page = Page::new("text", "2026-12-24, 2026-12-31");
    page.command("h");
    page.tells(EditorMsg::Find(FindMsg::How(How::Pattern)));
    page.tells(EditorMsg::Find(FindMsg::Says("(\\d+)-(\\d+)-(\\d+)".into())));
    page.tells(EditorMsg::Find(FindMsg::With("$3.$2.$1".into())));
    page.tells(EditorMsg::Find(FindMsg::Put { all: true }));
    assert_eq!(page.says(), "24.12.2026, 31.12.2026");
    page.tells(EditorMsg::Find(FindMsg::Says("(".into())));
    assert_eq!(page.all("tv-find__count"), ["Błędny wzorzec"]);
    // A long word in the place of a short one, many times in a line.
    let mut page = Page::new("text", "aXaXa");
    page.command("h");
    page.tells(EditorMsg::Find(FindMsg::Says("a".into())));
    page.tells(EditorMsg::Find(FindMsg::With("aaa".into())));
    page.tells(EditorMsg::Find(FindMsg::Put { all: true }));
    assert_eq!(page.says(), "aaaXaaaXaaa");
}

#[test]
fn the_same_word_is_shown() {
    let mut page = Page::new("python", "dawka = dawka + 1\nprint(dawka)");
    page.go(at(0, 0), at(0, 5));
    assert_eq!(page.all("is-same"), ["dawka", "dawka"]);
    page.go(at(0, 0), at(0, 7));
    assert!(page.all("is-same").is_empty(), "only words");
}

#[test]
fn long_lines_wrap() {
    let long = "x".repeat(150);
    let mut page = Page::new("text", &format!("a\n{long}\nb"));
    assert_eq!(page.y(2), "40px");
    page.tells(EditorMsg::Wrap);
    // 700 wide, 44 for the numbers and 28 beside: 89 letters of 7 pixels.
    assert_eq!(page.y(2), "60px");
    page.go(at(0, 1), at(0, 1));
    page.key("ArrowDown");
    page.key("ArrowDown");
    assert_eq!(page.cursor(), at(1, 90), "the second row of the same line");
    page.key("ArrowDown");
    assert_eq!(page.cursor(), at(2, 1));
    page.key("ArrowUp");
    assert_eq!(page.cursor(), at(1, 90));
    page.tells(EditorMsg::Sized(300.0, 400.0));
    assert_eq!(page.y(2), format!("{}px", 20 + 150usize.div_ceil((300 - 44 - 28) / 7) * 20));
}

#[test]
fn up_and_down_keep_the_column() {
    let mut page = Page::new("text", "abcdef\nab\nabcdef\n\tx");
    page.go(at(0, 5), at(0, 5));
    page.key("ArrowDown");
    assert_eq!(page.cursor(), at(1, 2));
    page.key("ArrowDown");
    assert_eq!(page.cursor(), at(2, 5));
    page.key("ArrowDown");
    assert_eq!(page.cursor(), at(3, 2), "a tab is as wide as it is drawn");
    page.key("ArrowDown");
    assert_eq!(page.cursor(), at(3, 2));
    page.key("Home");
    assert_eq!(page.cursor(), at(3, 1));
    page.key("Home");
    assert_eq!(page.cursor(), at(3, 0));
    page.command("ArrowUp");
    page.shift("ArrowDown");
    assert_eq!(page.marked(), (at(0, 0), at(1, 0)));
}

#[test]
fn problems_stay_with_their_lines() {
    let problem = |line, tone, says: &str| Problem { line, from: 0, to: 0, tone, says: says.into() };
    let editor = Editor::new(Locale::new("pl"), "sql", "select\n  a\nfrom b").problems(vec![problem(1, Tone::Bad, "Nie ma a"), problem(2, Tone::Warn, "Uważaj")]);
    let mut page = Page::of(editor);
    assert_eq!(page.all("tv-editor__said")[1], "1 błąd, 1 uwaga");
    page.go(at(0, 6), at(0, 6));
    page.types("\n");
    assert_eq!(page.desk.paper.having("tv-editor__nth").iter().position(|own| page.desk.paper.has(*own, "is-bad")), Some(2));
    page.tells(EditorMsg::NextProblem);
    assert_eq!(page.cursor(), at(2, 0));
    // One under a word goes with the word, and away with it.
    let under = |page: &Page| page.all("is-bad").into_iter().filter(|own| own.contains("dawak")).collect::<Vec<_>>();
    let editor = Editor::new(Locale::new("pl"), "sql", "max(b.dawak)").problems(vec![Problem { line: 0, from: 6, to: 11, tone: Tone::Bad, says: "".into() }]);
    let mut other = Page::of(editor);
    other.go(at(0, 0), at(0, 0));
    other.types("a ");
    assert_eq!(under(&other), ["dawak"]);
    other.types("b\n");
    assert_eq!(under(&other), ["dawak"]);
    other.go(at(1, 8), at(1, 8));
    other.types("x");
    assert!(other.all("tv-editor__line")[1].contains("daxwak") && under(&other).is_empty() && other.all("tv-editor__said").len() == 1);
    assert_eq!(page.all("tv-editor__problem"), ["Nie ma a"]);
    page.tells(EditorMsg::NextProblem);
    page.tells(EditorMsg::NextProblem);
    assert_eq!(page.cursor(), at(2, 0), "around the end");
}

#[test]
fn only_to_read() {
    let mut page = Page::of(Editor::new(Locale::new("pl"), "json", "{\n  \"a\": 1\n}").read_only());
    page.types("x\n");
    page.backspace();
    page.command("/");
    page.alt("ArrowDown");
    page.tells(EditorMsg::Find(FindMsg::Says("a".into())));
    page.tells(EditorMsg::Find(FindMsg::Put { all: true }));
    assert_eq!(page.says(), "{\n  \"a\": 1\n}");
    assert!(!page.key("Tab"), "the keyboard goes on to the next field");
    page.command("a");
    page.does(Does::Copy, at(0, 0), at(0, 1), "");
    assert_eq!(page.desk.copied, ["{\n  \"a\": 1\n}"]);
}

#[test]
fn ends_of_lines_stay_as_they_were() {
    let mut page = Page::new("text", "a\r\nb\r\n");
    page.go(at(0, 1), at(0, 1));
    page.types("\nc");
    assert_eq!(page.says(), "a\r\nc\r\nb\r\n");
}

#[test]
fn a_long_file_is_as_fast_as_a_short_one() {
    let source: String = (0..20_000).map(|nth| format!("def f{nth}(a):\n")).map(|own| own + "    return a\n").take(10_000).collect();
    let mut page = Page::new("python", &source);
    let lines = page.desk.paper.having("tv-editor__line").len();
    assert!(lines < 60, "{lines} lines are drawn");
    assert_eq!(page.desk.paper.place(page.desk.paper.having("tv-editor__sheet")[0], "h"), 20_001.0 * 20.0);
    page.desk.paper.touched = 0;
    page.types("a");
    assert!(page.desk.paper.touched < 30, "a letter touches {}", page.desk.paper.touched);
    // Half way down: the line with the cursor stays, wherever it is.
    page.tells(EditorMsg::Scrolled(200_000.0));
    let numbers = page.numbers();
    assert_eq!((numbers[0], numbers.contains(&10_001)), (1, true), "{numbers:?}");
    assert!(numbers.len() < 60);
    page.tells(EditorMsg::Scrolled(200_004.0));
    page.command("a");
    page.does(Does::Copy, at(0, 0), at(0, 1), "");
    assert_eq!(page.desk.copied[0].len(), source.len() + 1);
}

#[test]
fn select_all_of_a_phone_means_everything() {
    let source = "a\n".repeat(500);
    let mut page = Page::new("text", &source);
    let last = *page.numbers().last().expect("lines") - 1;
    page.go(at(0, 0), at(last, 1));
    assert_eq!(page.marked(), (at(0, 0), at(500, 0)));
}

#[test]
fn a_keyboard_that_writes_whole_lines() {
    // A word chosen from the row over the keyboard comes as a new line of text.
    let mut page = Page::new("text", "ala ma kto");
    page.does(Does::Line, at(0, 11), at(0, 11), "ala ma kota");
    assert_eq!((page.says(), page.cursor()), ("ala ma kota".into(), at(0, 11)));
    page.tells(EditorMsg::Undo);
    assert_eq!(page.says(), "ala ma kto");
}

/// A plain text the slow and sure way, beside the editor.
#[test]
fn whatever_the_hand_does_the_text_is_right() {
    let mut seed = 7u64;
    let mut next = |many: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as usize % many.max(1)
    };
    let place = |says: &str, letter: usize| {
        let before: String = says.chars().take(letter).collect();
        at(before.matches('\n').count(), before.rsplit('\n').next().map_or(0, |own| own.chars().count()))
    };
    let cut = |says: &str, from: usize, to: usize, with: &str| says.chars().take(from).chain(with.chars()).chain(says.chars().skip(to)).collect::<String>();
    for _ in 0..40 {
        let mut page = Page::new("text", "raz\n  dwa\n    trzy\n\nczterdzieści\n  ąę\n");
        let mut sure = page.says();
        let mut past = vec![sure.clone()];
        for _ in 0..60 {
            let long = sure.chars().count();
            let (a, b) = (next(long + 1), next(long + 1));
            let (from, to) = (a.min(b), a.max(b).min(a.min(b) + 6));
            let (first, last) = (place(&sure, from), place(&sure, to));
            match next(6) {
                0 => {
                    let with = ["x", "ż", "a\nb", "\n\n", "  c\n    d\n"][next(5)];
                    sure = cut(&sure, from, to, with);
                    page.does(Does::Paste, first, last, with);
                }
                1 if from < to => {
                    sure = cut(&sure, from, to, "");
                    page.go(first, last);
                    page.does(Does::Cut, first, last, "");
                }
                2 => {
                    let line = next(sure.matches('\n').count() + 1);
                    page.tells(EditorMsg::Fold(line));
                }
                3 => page.tells(EditorMsg::Wrap),
                4 => {
                    let asked = ["a", "\\w+$", "^ +", "zz|d"][next(4)];
                    page.tells(EditorMsg::Find(FindMsg::Open { replaces: true }));
                    if !page.desk.paper.having("tv-find__how")[2..].iter().all(|own| page.desk.paper.has(*own, "is-on")) {
                        page.tells(EditorMsg::Find(FindMsg::How(How::Pattern)));
                    }
                    page.tells(EditorMsg::Find(FindMsg::Says(asked.into())));
                    page.tells(EditorMsg::Find(FindMsg::Shut));
                    continue;
                }
                _ => {
                    page.go(first, last);
                    page.key(["ArrowUp", "ArrowDown", "PageDown", "Home", "End"][next(5)]);
                    continue;
                }
            }
            assert_eq!(page.says(), sure);
            if past.last() != Some(&sure) {
                past.push(sure.clone());
            }
            // What is drawn is what is there, and in order.
            let numbers = page.numbers();
            assert!(numbers.windows(2).all(|pair| pair[0] < pair[1]));
            let drawn: Vec<String> = page.desk.paper.having("tv-editor__line").into_iter().map(|own| page.desk.paper.attr(own, "line").to_owned()).collect();
            assert_eq!(drawn, numbers.iter().map(|own| (own - 1).to_string()).collect::<Vec<_>>());
        }
        while let Some(was) = past.pop() {
            assert_eq!(page.says(), was);
            for _ in 0..3 {
                if page.says() == was && !past.is_empty() {
                    page.tells(EditorMsg::Undo);
                }
            }
        }
    }
}
