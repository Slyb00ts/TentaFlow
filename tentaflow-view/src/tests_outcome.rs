// =============================================================================
// File: tentaflow-view/src/tests_outcome.rs
// Purpose: What comes out of a piece of a notebook is read whatever it is, nothing in
//          it is run, and what is broken is shown as it came.
// =============================================================================

use std::rc::Rc;

use crate::data::json::Json;
use crate::outcome::{html, Outcome, OutcomeMsg, CHANCES, CIRCUIT, COUNTS, FAILURE, STATE};
use crate::paper::Desk;
use crate::prose::{bare, Block};
use crate::quantum::{Circuit, Does};
use crate::Locale;

fn json(says: &str) -> Json {
    Json::read(says).unwrap_or_else(|| panic!("is not read: {says}"))
}

fn said(says: &str) -> Json {
    Json::Text(says.into())
}

fn came(all: Vec<(&str, Json)>) -> OutcomeMsg {
    OutcomeMsg::Set(Rc::new(Json::Named(all.into_iter().map(|own| (own.0.into(), own.1)).collect())))
}

fn desk(all: Vec<(&str, Json)>) -> Desk<Outcome> {
    let mut desk = Desk::new(Outcome::new(Locale::default(), "Wynik komórki 1"));
    desk.send(came(all));
    desk
}

fn press(desk: &mut Desk<Outcome>, class: &str) {
    let id = desk.paper.having(class)[0];
    desk.press(id);
}

// ---- data as they are written -----------------------------------------------------

#[test]
fn data_keep_their_order_and_their_numbers() {
    let own = json(r#" {"z": 1.50, "a": [true, null, -2e-3], "żółw": "x\n\"y\" \u0142\ud83d\ude00", "big": 123456789012345678901234567890, "e": {}, "l": []} "#);
    assert_eq!(own.named().iter().map(|own| &*own.0).collect::<Vec<_>>(), ["z", "a", "żółw", "big", "e", "l"]);
    assert_eq!(own.get("z"), Some(&Json::Number("1.50".into())));
    assert_eq!(own.get("big"), Some(&Json::Number("123456789012345678901234567890".into())));
    assert_eq!(own.get("żółw").and_then(Json::text).map(|own| &**own), Some("x\n\"y\" ł😀"));
    assert_eq!(own.get("a").expect("is there").list()[2].number(), Some(-0.002));
    // Written again it is the same.
    assert_eq!(json(&own.write()), own);
    assert!(own.write().contains("\n  \"a\": [\n    true,\n    null,\n    -2e-3\n  ]"));
}

#[test]
fn what_is_not_data_is_not_read() {
    for own in ["", "{", "[1,]", "[1 2]", "{\"a\" 1}", "{a: 1}", "\"never ends", "\"\\q\"", "\"\\u12\"", "\"\\ud83d\\u0041\"", "01x", "+1", ".5", "1 2", "tru", "'a'", "{\"a\":1,}", "-", "\"\\"] {
        assert_eq!(Json::read(own), None, "{own}");
    }
    assert_eq!(json("NaN").number(), None);
    assert_eq!(json("[-Infinity]").list()[0], Json::Number("-Infinity".into()));
    assert!(Json::read(&"[".repeat(100_000)).is_none());
    assert_eq!(json("3").count(), Some(3));
    assert_eq!([json("-3").count(), json("3.5").count(), json("1e99").count()], [None; 3]);
}

// ---- pages ------------------------------------------------------------------------

#[test]
fn a_table_of_a_program_is_a_table() {
    let blocks = html::read("<div><style scoped>.a > b { x: 1 }</style><table border='1'><thead><tr><th></th><th>oddział</th><th>opisy</th></tr></thead><tbody><tr><th>0</th><td>SOR &amp; izba</td><td>1 284</td></tr><tr><th>1</th><td>Ginekologia</td><td>NaN</td></tr></tbody></table><p>2 rows &times; 2 columns</p></div>");
    let [Block::Table { head, ends, rows }, Block::Words(under)] = &blocks[..] else { panic!("{blocks:?}") };
    assert_eq!((head.len(), rows.len()), (3, 2));
    assert_eq!(*ends, [true, false, true]);
    assert_eq!(&*rows[0][1][0].text, "SOR & izba");
    assert!(rows[0][0][0].strong && !rows[0][1][0].strong);
    assert_eq!(&*under[0].text, "2 rows × 2 columns");
}

#[test]
fn nothing_of_a_page_is_run_or_fetched() {
    let page = r#"<script>if (a < b) { "</b>" } alert(1)</script><p onclick="alert(1)">Tak <a href="javascript:alert(1)">tu</a>, <a href=" HTTPS://x.pl/a?b=1&amp;c=2 ">tam</a><img src="https://x.pl/pixel.png" onerror="alert(1)" alt="kot"></p><iframe src="https://x.pl"><p>w środku</p></iframe><form><input value="a"><p>formularz</p></form><svg><text>rysunek</text></svg><STYLE>p{}</STYLE>"#;
    let blocks = html::read(page);
    let [Block::Words(runs)] = &blocks[..] else { panic!("{blocks:?}") };
    assert_eq!(runs.iter().map(|own| &*own.text).collect::<String>(), "Tak tu, tam[kot]");
    assert_eq!(runs.iter().filter_map(|own| own.link.as_deref()).collect::<Vec<_>>(), ["HTTPS://x.pl/a?b=1&c=2"]);
}

#[test]
fn a_page_with_mistakes_is_still_read() {
    let words = |says: &str| bare(&html::read(says));
    assert_eq!(words("zażółć 5 < 6 i 7<8"), "zażółć 5 < 6 i 7<8");
    assert_eq!(words("<b>grubo <i>i pochyło</b> dalej"), "grubo i pochyło dalej");
    assert_eq!(words("<p>a<p>b</p></p></div>c"), "a\nb\nc");
    assert_eq!(words("<ul><li>raz<li>dwa <ol><li>w środku</ol></ul>").matches("w środku").count(), 1);
    assert_eq!(words("&lt;b&gt; &unknown; &#322;&#x142; &#0; &"), "<b> &unknown; łł &#0; &");
    assert_eq!(words("<p title='a > b'>tak</p>"), "tak");
    assert_eq!(words("<p"), "");
    assert_eq!(words("<!-- nie --><!doctype html>tak<!-- nigdy"), "tak");
    assert_eq!(words(&format!("{}tak", "<div>".repeat(20_000))), "tak");
    assert!(html::read("<table></table><table><tr></tr></table>").is_empty());
    assert_eq!(html::read("<pre>\n  a\n    b\n</pre>"), [Block::Code { language: "".into(), text: "  a\n    b".into() }]);
    // Letters of any alphabet cut anywhere.
    let odd = "ł<ó='ą\"é>&ż;<a hréf=ł/>≤</ ł><table><td>ż<tr>";
    for (at, _) in odd.char_indices() {
        html::read(&odd[at..]);
        html::read(&odd[..at]);
    }
}

// ---- failures ---------------------------------------------------------------------

const CLASSIC: &str = "\u{1b}[31mTraceback (most recent call last):\u{1b}[0m\n  File \"<cell 6>\", line 4, in <module>\n    wynik = przygotuj(opisy, \"wiek\")\n  File \"/home/praca/analiza/przygotowanie.py\", line 27, in przygotuj\n    kolumna = ramka[nazwa]\n  File \"/usr/lib/python3.12/site-packages/pandas/core/frame.py\", line 4102, in __getitem__\n    indexer = self.columns.get_loc(key)\npandas.errors.KeyError: 'wiek'\n";

#[test]
fn a_failure_says_what_and_where_first() {
    let mut desk = desk(vec![(FAILURE, said(CLASSIC))]);
    assert_eq!(desk.words("tv-fail__name"), ["KeyError"]);
    assert_eq!(desk.words("tv-fail__says"), ["'wiek'"]);
    // The last place in somebody's own code, not in a library.
    let place = desk.words("tv-fail__place");
    assert!(place[0].contains("analiza/przygotowanie.py, wiersz 27") && place[0].contains("kolumna = ramka[nazwa]"), "{place:?}");
    let steps = desk.words("tv-fail__step");
    assert_eq!(steps.len(), 3);
    assert!(steps[0].contains("Komórka 6, wiersz 4") && steps[1].contains("przygotuj") && steps[2].contains("pandas/core/frame.py, wiersz 4102"), "{steps:?}");
    assert!(desk.words("tv-fold")[0].contains("3 kroki"));
    desk.send(OutcomeMsg::Copy);
    assert_eq!(desk.copied, [CLASSIC.trim_end().replace("\u{1b}[31m", "").replace("\u{1b}[0m", "")]);
}

#[test]
fn a_notebook_points_at_the_line() {
    let own = "---------------------------------------------------------------------------\nZeroDivisionError                         Traceback (most recent call last)\nCell In[3], line 2\n      1 a = 1\n----> 2 b = a / 0\n      3 c = b\n\nFile ~/praca/liczenie.py:12, in dziel(a, b)\n     11 def dziel(a, b):\n---> 12     return a / b\n\nZeroDivisionError: division by zero";
    let desk = desk(vec![(FAILURE, said(own))]);
    assert_eq!(desk.words("tv-fail__name"), ["ZeroDivisionError"]);
    assert_eq!(desk.words("tv-fail__says"), ["division by zero"]);
    let steps = desk.words("tv-fail__step");
    assert!(steps.len() == 2 && steps[0].contains("Komórka 3, wiersz 2") && steps[0].contains("b = a /"), "{steps:?}");
    assert!(steps[1].contains("dziel") && steps[1].contains("a / b"), "{steps:?}");
}

#[test]
fn a_failure_of_another_kind_is_said_too() {
    let mut list = desk(vec![(FAILURE, json(r#"["Killed", "out of memory"]"#))]);
    assert_eq!((list.words("tv-fail__name"), list.words("tv-fail__says")), (vec!["Killed".to_owned()], vec!["out of memory".to_owned()]));
    list.send(came(vec![(FAILURE, said("segmentation fault (core dumped)"))]));
    assert_eq!((list.words("tv-fail__name"), list.words("tv-fail__says")), (vec!["Komórka się nie wykonała".to_owned()], vec!["segmentation fault (core dumped)".to_owned()]));
    list.send(came(vec![(FAILURE, said(""))]));
    assert_eq!(list.words("tv-fail__name"), ["Komórka się nie wykonała"]);
    let many = desk(vec![(FAILURE, said("ValueError: first line\nsecond line\n\nafter"))]);
    assert_eq!(many.words("tv-fail__says"), ["first line\nsecond line"]);
    // In the source of the program itself there is no way to it.
    let source = desk(vec![(FAILURE, said("  File \"<cell 2>\", line 1\n    a = = 1\n        ^\nSyntaxError: invalid syntax"))]);
    assert!(source.words("tv-fail__place")[0].contains("a ="));
}

// ---- which shape, and how much of it ------------------------------------------------

#[test]
fn the_shape_that_says_most_comes_first_and_another_can_be_seen() {
    let all = || vec![("text/plain", said("zwykły")), ("text/html", said("<p>strona</p>")), ("application/x-nobody-knows", said("?")), ("image/png", Json::Nothing)];
    let mut desk = desk(all());
    assert_eq!(desk.control.shape(), Some("text/html"));
    assert_eq!(desk.words("tv-switcher__one"), ["Tabela i opis", "Tekst"]);
    desk.send(OutcomeMsg::Show(1));
    assert_eq!(desk.words("tv-outcome__line"), ["zwykły"]);
    // The same piece runs again: a person still looks at the text.
    let mut again = all();
    again[0].1 = said("nowy");
    desk.send(came(again));
    assert_eq!(desk.words("tv-outcome__line"), ["nowy"]);
    desk.send(came(vec![("text/markdown", said("# Tytuł"))]));
    assert_eq!(desk.control.shape(), Some("text/markdown"));
    assert!(desk.words("tv-switcher__one").is_empty());
}

#[test]
fn nothing_came_and_nothing_known_came() {
    let mut desk = desk(vec![]);
    assert_eq!(desk.words("tv-outcome__none"), ["Ta komórka nic nie zwróciła"]);
    desk.send(came(vec![("application/x-nobody-knows", said("?"))]));
    assert_eq!(desk.words("tv-outcome__none").len(), 1);
}

#[test]
fn a_long_text_begins_short_and_opens() {
    let long: String = (1..=60).map(|own| format!("wiersz {own}\n")).collect();
    let mut desk = desk(vec![("text/plain", said(&long))]);
    assert!(desk.words("tv-outcome__line").len() < 40);
    assert_eq!(desk.words("tv-outcome__all"), ["Pokaż wszystko, 60 wierszy"]);
    press(&mut desk, "tv-outcome__all");
    assert_eq!(desk.words("tv-outcome__line").len(), 60);
    assert_eq!(desk.words("tv-outcome__all"), ["Zwiń"]);
    desk.send(OutcomeMsg::Copy);
    assert_eq!(desk.copied[0].lines().count(), 60);
    // Two lines more than fit are simply shown.
    let short: String = (1..=26).map(|own| format!("{own}\n")).collect();
    desk.send(came(vec![("text/plain", said(&short))]));
    assert_eq!(desk.words("tv-outcome__line").len(), 26);
    assert!(desk.words("tv-outcome__all").is_empty());
}

#[test]
fn a_very_long_text_says_how_much_of_it_is_left() {
    let long = "x\n".repeat(5_000);
    let mut desk = desk(vec![("text/plain", said(&long))]);
    assert_eq!(desk.words("tv-outcome__all")[0], "Pokaż wszystko, 5000 wierszy".replace("5000", &Locale::default().number(5000.0, 0)).replace('\u{a0}', " "));
    press(&mut desk, "tv-outcome__all");
    assert_eq!(desk.words("tv-outcome__line").len(), 2_000);
    assert!(desk.words("tv-outcome__foot")[0].contains("wierszy"));
}

#[test]
fn a_text_kept_in_lines_is_one_text() {
    let desk = desk(vec![("text/plain", json(r#"["raz\n", "dwa\n", "trzy"]"#))]);
    assert_eq!(desk.words("tv-outcome__line"), ["raz", "dwa", "trzy"]);
}

#[test]
fn data_open_and_shut() {
    let mut desk = desk(vec![("application/json", json(r#"{"a": {"b": [1, 2]}, "long": [1,2,3,4,5,6,7], "none": null, "empty": []}"#))]);
    let rows = |desk: &Desk<Outcome>| desk.words("tv-tree__row");
    // What is long is shut at first.
    assert_eq!(rows(&desk), ["{4}", "a {1}", "b [2]", "long [7]", "none null", "empty [0]"]);
    desk.send(OutcomeMsg::Fold("$/1".into()));
    assert_eq!(rows(&desk).len(), 13);
    desk.send(OutcomeMsg::Fold("$".into()));
    assert_eq!(rows(&desk).len(), 1);
}

#[test]
fn a_long_list_comes_in_pieces() {
    let long = format!("[{}]", (0..120).map(|own| own.to_string()).collect::<Vec<_>>().join(","));
    let mut desk = desk(vec![("application/json", json(&long))]);
    assert_eq!(desk.words("tv-tree__row").len(), 52);
    assert_eq!(desk.words("tv-tree__row")[51], "Jeszcze 70");
    desk.send(OutcomeMsg::More("$".into()));
    desk.send(OutcomeMsg::More("$".into()));
    assert_eq!(desk.words("tv-tree__row").len(), 121);
}

// ---- pictures and what is broken ------------------------------------------------------

#[test]
fn a_picture_is_a_picture_and_nothing_else() {
    let one = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk";
    let seen = desk(vec![("image/png", said(&format!("{}\n{}\n", &one[..30], &one[30..])))]);
    let picture = seen.paper.inside(seen.paper.having("tv-outcome__picture")[0]).into_iter().find(|id| seen.paper.has_attr(*id, "src")).expect("is there");
    assert_eq!(seen.paper.attr(picture, "src"), format!("data:image/png;base64,{one}"));
    for own in ["https://x.pl/pixel.png", "data:image/svg+xml;base64,AAAAAAAAAAAAAAAAAAAAAAAAAA", "za krótki", ""] {
        let broken = desk(vec![("image/png", said(own))]);
        assert_eq!(broken.words("tv-outcome__broken").len(), 1, "{own}");
    }
}

#[test]
fn what_is_broken_is_shown_as_it_came() {
    for (shape, own) in [(CIRCUIT, r#"{"numQubits": 2, "ops": "none"}"#), (CIRCUIT, "[]"), (STATE, r#"{"amplitudes": []}"#), (STATE, "3"), (COUNTS, r#"{"series": [{"name": "a"}]}"#), (COUNTS, r#"{"counts": {}}"#), (CHANCES, "[]"), (CHANCES, r#"{"probabilities": "x"}"#)] {
        let seen = desk(vec![(shape, json(own))]);
        let words = seen.words("tv-outcome__broken");
        assert_eq!(words.len(), 1, "{shape} {own}");
        assert!(words[0].contains("Nie da się tego pokazać"));
    }
}

// ---- circuits, states and measurements --------------------------------------------------

#[test]
fn a_circuit_of_a_program_is_drawn() {
    let own = json(r#"{"numQubits":3,"numClbits":2,"clbitRegisters":[{"name":"c","start":0,"size":2}],"ops":[
        {"kind":{"Gate":{"gate":"H","qubits":[0]}},"conditions":[]},
        {"kind":{"Gate":{"gate":{"Rx":0.5},"qubits":[1]}},"conditions":[]},
        {"kind":{"Gate":{"gate":{"U":[0.1,0.2,0.3]},"qubits":[2]}},"conditions":[]},
        {"kind":{"GlobalPhase":0.3},"conditions":[]},
        {"kind":{"Gate":{"gate":"Cx","qubits":[0,2]}},"conditions":[]},
        {"kind":{"Measure":{"qubit":0,"clbit":1}},"conditions":[]},
        {"kind":{"Gate":{"gate":"X","qubits":[1]}},"conditions":[{"Bit":{"clbit":1,"value":true}}]}]}"#);
    let circuit = Circuit::read(&own).expect("is read");
    assert_eq!((circuit.wires, circuit.bits), (3, 2));
    let names: Vec<&str> = circuit.ops.iter().map(|own| own.does.id()).filter(|own| *own != "GlobalPhase").collect();
    assert_eq!(names, ["H", "Rx", "U", "Cx", "Measure", "X"]);
    let seen = desk(vec![(CIRCUIT, own)]);
    assert!(seen.words("tv-outcome__broken").is_empty());
    assert!(matches!(circuit.ops[0].does, Does::Gate(_)));
    // Lines that are not there, and gates nobody knows.
    for own in [r#"{"numQubits":1,"ops":[{"kind":{"Gate":{"gate":"H","qubits":[4]}}}]}"#, r#"{"numQubits":1,"ops":[{"kind":{"Gate":{"gate":"Nobody","qubits":[0]}}}]}"#, r#"{"numQubits":2,"ops":[{"kind":{"Gate":{"gate":"Cx","qubits":[0,0]}}}]}"#, r#"{"numQubits":2,"ops":[{"kind":{"Gate":{"gate":"Cx","qubits":[0]}}}]}"#, r#"{"numQubits":1,"numClbits":1,"ops":[{"kind":{"Measure":{"qubit":0,"clbit":3}}}]}"#] {
        let own = json(own);
        assert!(Circuit::read(&own).is_none(), "{}", own.write());
    }
}

#[test]
fn a_state_shows_its_numbers_and_its_balls() {
    let h = std::f64::consts::FRAC_1_SQRT_2;
    let mut seen = desk(vec![(STATE, json(&format!(r#"{{"numQubits": 2, "amplitudes": [{h},0,0,0,0,0,0,{h}]}}"#)))]);
    let rows = seen.words("tv-amps__row");
    assert!(rows.iter().any(|own| own.contains("|00⟩")) && rows.iter().any(|own| own.contains("|11⟩")), "{rows:?}");
    assert_eq!(seen.words("tv-ball").len(), 2);
    // Only the largest came: what is not known is not drawn.
    seen.send(came(vec![(STATE, json(r#"{"numQubits": 20, "top": [{"index": 5, "amplitude": [0.5, 0]}]}"#))]));
    assert_eq!(seen.words("tv-ball").len(), 0);
    assert!(seen.words("tv-amps__row").iter().any(|own| own.contains("00000000000000000101")));
}

#[test]
fn measurements_stand_beside_what_should_be() {
    let one = json(r#"{"shots": 1000, "series": [{"name":"Ideal","counts":{"0 0":0.5,"1 1":0.5}},{"name":"Maszyna","counts":{"0 0":480,"0 1":25,"1 1":495}}]}"#);
    let mut seen = desk(vec![(COUNTS, one)]);
    let rows = seen.words("tv-odds__one");
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert!(rows[0].contains("48%") && rows[1].contains("2,5%"), "{rows:?}");
    assert_eq!(seen.words("tv-outcome__foot")[0].replace('\u{a0}', " "), format!("{} pomiarów", Locale::default().number(1000.0, 0).replace('\u{a0}', " ")));
    // Three of them are a chart.
    let many = json(r#"{"series": [{"name":"A","counts":{"0":3,"1":1}},{"name":"B","counts":{"0":1,"1":1}},{"name":"C","counts":{"0":1,"1":3}}]}"#);
    seen.send(came(vec![(COUNTS, many)]));
    assert_eq!(seen.words("tv-outcome__chart").len(), 1);
    // One alone, without what should be.
    seen.send(came(vec![(COUNTS, json(r#"{"counts": {"01": 7, "10": 3}}"#))]));
    assert_eq!(seen.words("tv-odds__one").len(), 2);
}
