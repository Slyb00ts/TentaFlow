// =============================================================================
// File: tentaflow-view/src/tests_work.rs
// Purpose: Files, news, dictation and tabs, used through what stands on the
//          screen.
// =============================================================================

use std::cell::Cell;
use std::rc::Rc;

use crate::data::{Field, FieldKind, Taken, Value, Wants};
use crate::files::{Files, FilesMsg, Went};
use crate::form::{Form, FormMsg};
use crate::head::{tabs, Tab};
use crate::node::{boxed, text, Event, Node, On, Phase, Str};
use crate::paper::Desk;
use crate::parts::{self, Button};
use crate::run::{Control, Cx};
use crate::things::{things, Thing};
use crate::toasts::{Say, Toasts, ToastsMsg};
use crate::windows::{beside, menu, Window};
use crate::voice::{Dictation, Hears, VoiceMsg};
use crate::Locale;

fn file(ticket: u32, name: &str, size: f64) -> Taken {
    Taken { ticket, name: name.into(), path: "".into(), size, kind: "".into(), picture: None, is_folder: false }
}

fn dropped(files: Vec<Taken>) -> Event {
    Event { files, phase: Phase::End, ..Event::default() }
}

/// A list of files with a clock the test moves.
fn uploads(wants: Wants) -> (Desk<Files>, Rc<Cell<i64>>) {
    let clock = Rc::new(Cell::new(1_000_000));
    let now = clock.clone();
    (Desk::new(Files::new(wants, Locale::new("pl").now(move || now.get()))), clock)
}

fn give<C: Control>(desk: &mut Desk<C>, class: &str, files: Vec<Taken>) {
    let place = desk.paper.having(class)[0];
    assert!(desk.event(place, On::Files, dropped(files)));
}

#[test]
fn two_files_go_at_a_time_and_the_next_one_when_there_is_room() {
    let (mut desk, _) = uploads(Wants::any().many());
    give(&mut desk, "tv-drop", (1..=4).map(|at| file(at, &format!("scan-{at}.dcm"), 1e6)).collect());
    assert_eq!(desk.told, ["send", "send"]);
    assert_eq!(desk.words("tv-upload__says")[3], "1 MB · czeka na swoją kolej");
    desk.send(FilesMsg::Went(1, Went::Done("".into())));
    assert_eq!(desk.told, ["send", "send", "send"]);
    assert!(desk.words("tv-upload-sum")[0].starts_with("Wysyłanie: 4 pliki gotowe 1 z 4"), "{:?}", desk.words("tv-upload-sum"));
    for id in 2..=4 {
        desk.send(FilesMsg::Went(id, Went::Done("".into())));
    }
    assert_eq!(desk.told.last(), Some(&"quiet"));
    assert!(desk.words("tv-upload-sum")[0].starts_with("Wysłano: 4 pliki 4 MB"), "{:?}", desk.words("tv-upload-sum"));
    assert_eq!(desk.control.arrived().count(), 4);
}

#[test]
fn the_speed_and_the_time_left_are_worked_out_from_what_went() {
    let (mut desk, clock) = uploads(Wants::any().many());
    give(&mut desk, "tv-drop", vec![file(1, "dawki.parquet", 50e6)]);
    assert_eq!(desk.words("tv-upload__says"), ["0 B z 50 MB"]);
    clock.set(clock.get() + 1_000);
    desk.send(FilesMsg::Went(1, Went::Sent(10e6)));
    assert_eq!(desk.words("tv-upload__says"), ["10 MB z 50 MB · 10 MB/s · zostało 4 s"]);
    // A moment later there is too little to tell a new speed from.
    clock.set(clock.get() + 50);
    desk.send(FilesMsg::Went(1, Went::Sent(10.1e6)));
    assert_eq!(desk.words("tv-upload__says"), ["10,1 MB z 50 MB · 10 MB/s · zostało 4 s"]);
}

#[test]
fn a_file_that_does_not_fit_says_why_and_is_not_sent() {
    let (mut desk, _) = uploads(Wants::ends(&["csv", "tar.gz"]).most(2e9).many());
    assert_eq!(desk.words("tv-drop__about"), ["CSV lub TAR.GZ, do 2 GB"]);
    let folder = Taken { is_folder: true, ..file(9, "badania", 0.0) };
    give(&mut desk, "tv-drop", vec![file(1, "Opis.PDF", 10.0), file(2, "duże.csv", 3e9), file(3, "KOPIA.TAR.GZ", 10.0), folder, file(4, "csv", 10.0)]);
    assert_eq!(desk.told, ["send"]);
    assert_eq!(
        desk.words("tv-upload__says"),
        ["Tego pliku nie można dodać. Można: CSV lub TAR.GZ", "Plik ma 3 GB, a można dodać do 2 GB", "0 B z 10 B", "To jest folder. Wybierz pliki", "Tego pliku nie można dodać. Można: CSV lub TAR.GZ"]
    );
    // It would be refused again, so there is nothing to try.
    assert!(desk.words("tv-upload__does").iter().all(|words| words.is_empty()));
    assert_eq!(desk.paper.inside(desk.paper.having("tv-upload__does")[0]).into_iter().filter(|id| desk.paper.has(*id, "tv-btn")).count(), 1);
}

#[test]
fn from_a_folder_only_what_fits_is_taken() {
    let (mut desk, _) = uploads(Wants::ends(&["dcm"]).folder());
    give(&mut desk, "tv-drop", vec![Taken { path: "2026/12/a.dcm".into(), ..file(1, "a.dcm", 10.0) }, Taken { path: "2026/opis.txt".into(), ..file(2, "opis.txt", 10.0) }]);
    assert_eq!(desk.words("tv-upload__name"), ["2026/12/a.dcm"]);
    assert_eq!(desk.forgotten, [2]);
    let (mut desk, _) = uploads(Wants::ends(&["dcm"]).folder());
    give(&mut desk, "tv-drop", vec![file(1, "a.txt", 10.0), file(2, "b.txt", 10.0)]);
    assert_eq!(desk.words("tv-hint"), ["W tym folderze nie ma pasujących plików"]);
}

#[test]
fn a_failed_file_can_be_sent_again_and_a_stopped_one_makes_room() {
    let (mut desk, _) = uploads(Wants::any().many());
    give(&mut desk, "tv-drop", (1..=3).map(|at| file(at, "x.bin", 10.0)).collect());
    desk.send(FilesMsg::Went(1, Went::Failed("Połączenie zostało zerwane".into())));
    assert_eq!(desk.told, ["send", "send", "send"]);
    let does = desk.paper.having("tv-upload__does")[0];
    let again = desk.paper.inside(does).into_iter().find(|id| desk.paper.attr(*id, "aria-label") == "Spróbuj ponownie").unwrap();
    desk.press(again);
    // Two others are on their way, so it waits for its turn.
    assert_eq!(desk.words("tv-upload__says")[0], "10 B · czeka na swoją kolej");
    desk.send(FilesMsg::Drop(2));
    assert_eq!(desk.told, ["send", "send", "send", "stop", "send"]);
    assert_eq!(desk.forgotten, [2]);
    assert_eq!(desk.words("tv-upload").len(), 3, "it closes before the eyes");
    desk.wait();
    assert_eq!(desk.words("tv-upload").len(), 2);
    // News about what was stopped comes too late and changes nothing.
    desk.send(FilesMsg::Went(2, Went::Done("".into())));
    assert_eq!(desk.words("tv-upload").len(), 2);
}

#[test]
fn of_thousands_of_files_the_ones_to_look_at_are_shown() {
    let (mut desk, _) = uploads(Wants::any().folder());
    give(&mut desk, "tv-drop", (1..=3000).map(|at| file(at, &format!("{at:04}.dcm"), 10.0)).collect());
    assert_eq!(desk.words("tv-upload").len(), 60);
    assert_eq!(desk.words("tv-hint"), ["i jeszcze 2940 plików"]);
    for id in 1..=100 {
        desk.send(FilesMsg::Went(id, if id == 70 { Went::Failed("Brak miejsca".into()) } else { Went::Done("".into()) }));
    }
    assert_eq!(desk.words("tv-upload__name")[1], "0070.dcm", "{:?}", &desk.words("tv-upload__name")[..3]);
}

#[test]
fn files_held_over_the_place_are_seen_before_they_are_dropped() {
    let (mut desk, _) = uploads(Wants::any().many());
    let place = desk.paper.having("tv-files")[0];
    assert!(desk.event(place, On::Files, Event::default()));
    assert_eq!(desk.words("tv-drop__title"), ["Upuść tutaj"]);
    assert!(desk.event(place, On::Files, Event { phase: Phase::Cancel, ..Event::default() }));
    assert_eq!(desk.words("tv-drop__title"), ["Przeciągnij pliki albo wybierz"]);
}

// ---- a form ------------------------------------------------------------------

struct Sheet {
    form: Form,
    read: Option<Vec<(Str, Value)>>,
}

#[derive(Clone)]
enum SheetMsg {
    Form(FormMsg),
    Save,
}

impl Control for Sheet {
    type Msg = SheetMsg;

    fn view(&self) -> Node<SheetMsg> {
        self.form.view(None).map(SheetMsg::Form)
    }

    fn update(&mut self, message: SheetMsg, cx: &mut Cx<SheetMsg>) {
        match message {
            SheetMsg::Form(message) => cx.inside(SheetMsg::Form, |cx| self.form.update(message, cx)),
            SheetMsg::Save => self.read = self.form.read(None, cx),
        }
    }
}

fn sheet(field: Field) -> Desk<Sheet> {
    Desk::new(Sheet { form: Form::new("form", vec![field].into(), Locale::new("pl")), read: None })
}

#[test]
fn a_form_has_one_file_and_lets_go_of_the_one_before() {
    let mut desk = sheet(Field::new("key", "Certyfikat", FieldKind::File(Wants::ends(&["pem"]).most(1e6))).required());
    desk.send(SheetMsg::Save);
    assert!(desk.control.read.is_none());
    assert_eq!(desk.words("tv-hint"), ["To pole musi być wypełnione"]);
    give(&mut desk, "tv-drop", vec![file(1, "stary.pem", 100.0)]);
    assert_eq!(desk.words("tv-given")[0], "stary.pem 100 B Zmień");
    give(&mut desk, "tv-given", vec![file(2, "nowy.txt", 100.0)]);
    assert_eq!(desk.words("tv-hint"), ["Tego pliku nie można dodać. Można: PEM"]);
    assert_eq!(desk.words("tv-given")[0], "stary.pem 100 B Zmień");
    give(&mut desk, "tv-given", vec![file(3, "nowy.pem", 200.0)]);
    assert_eq!(desk.forgotten, [2, 1]);
    desk.send(SheetMsg::Save);
    assert!(matches!(&desk.control.read.as_ref().unwrap()[0].1, Value::File(file) if file.ticket == 3));
}

#[test]
fn a_given_value_is_copied_and_is_no_answer_of_the_person() {
    let address = "https://tentaflow.example/oauth/microsoft";
    let fields = vec![Field::new("back", "Adres zwrotny", FieldKind::Text).given()];
    let mut desk = Desk::new(Sheet { form: Form::new("form", fields.into(), Locale::new("pl")).with("back", Value::Text(address.into())), read: None });
    let input = desk.paper.having("tv-field__input")[0];
    assert!(desk.paper.has_attr(input, "readonly"));
    desk.press(desk.paper.having("tv-field__do")[0]);
    assert_eq!(desk.copied, [address]);
    assert!(!desk.control.form.touched());
}

#[test]
fn what_is_spoken_goes_to_the_end_of_the_field_and_can_be_taken_back() {
    let mut desk = sheet(Field::new("what", "Opis", FieldKind::Long).spoken());
    let area = desk.paper.having("tv-area")[0];
    desk.type_in(area, "Pilne.");
    let mic = desk.paper.having("tv-field__do")[0];
    desk.press(mic);
    assert_eq!(desk.told, ["speak"]);
    desk.send(SheetMsg::Form(FormMsg::Said(" Aparat nie działa. ".into())));
    desk.send(SheetMsg::Form(FormMsg::Said("Od rana.".into())));
    assert_eq!(desk.paper.attr(area, "value"), "Pilne. Aparat nie działa. Od rana.");
    desk.send(SheetMsg::Form(FormMsg::Voice(VoiceMsg::Undo)));
    assert_eq!(desk.paper.attr(area, "value"), "Pilne. Aparat nie działa.");
    // Somebody typed after it, so it is not known any more what to take back.
    desk.type_in(area, "Pilne. Aparat nie działa, serwis wezwany.");
    desk.send(SheetMsg::Form(FormMsg::Voice(VoiceMsg::Undo)));
    assert_eq!(desk.paper.attr(area, "value"), "Pilne. Aparat nie działa, serwis wezwany.");
    desk.send(SheetMsg::Form(FormMsg::Voice(VoiceMsg::Stop)));
    assert_eq!(desk.told, ["speak", "hush"]);
    assert!(desk.paper.having("tv-voice").is_empty());
}

// ---- dictation ---------------------------------------------------------------

#[test]
fn a_pause_lasts_until_the_person_ends_it() {
    let mut desk = Desk::new(Dictation::new(Locale::new("pl")));
    assert_eq!(desk.words("tv-voice__state"), ["Włączam mikrofon 00:00"]);
    desk.send(VoiceMsg::Now(Hears::Listening));
    desk.send(VoiceMsg::Heard { level: 0.5, ms: 61_000.0 });
    assert_eq!(desk.words("tv-voice__state"), ["Słucha 01:01"]);
    let pause = desk.says("tv-btn", "Pauza");
    desk.press(pause);
    // The last sentence is still being recognized; that does not begin again.
    desk.send(VoiceMsg::Now(Hears::Listening));
    desk.send(VoiceMsg::Heard { level: 0.9, ms: 62_000.0 });
    assert_eq!(desk.words("tv-voice__state"), ["Pauza 01:01"]);
    let go_on = desk.says("tv-btn", "Wznów");
    desk.press(go_on);
    assert_eq!(desk.told, ["pause", "resume"]);
    desk.send(VoiceMsg::Command("list".into()));
    assert_eq!(desk.words("tv-voice__state"), ["Polecenie: lista 01:01"]);
    desk.wait();
    assert_eq!(desk.words("tv-voice__state"), ["Słucha 01:01"]);
    desk.send(VoiceMsg::Now(Hears::Denied));
    assert_eq!(desk.paper.attr(desk.paper.having("tv-voice")[0], "role"), "alert");
}

// ---- news --------------------------------------------------------------------

struct Corner {
    toasts: Toasts<CornerMsg>,
    back: usize,
}

#[derive(Clone)]
enum CornerMsg {
    Say(Say<Box<CornerMsg>>),
    Toasts(ToastsMsg),
    Back,
}

impl Control for Corner {
    type Msg = CornerMsg;

    fn view(&self) -> Node<CornerMsg> {
        boxed("").child(self.toasts.view(CornerMsg::Toasts))
    }

    fn update(&mut self, message: CornerMsg, cx: &mut Cx<CornerMsg>) {
        match message {
            CornerMsg::Say(say) => cx.say(say.map(|message| *message)),
            CornerMsg::Toasts(message) => {
                if let Some(message) = self.toasts.update(message, cx, CornerMsg::Toasts) {
                    self.update(message, cx);
                }
            }
            CornerMsg::Back => self.back += 1,
        }
        self.toasts.gather(cx, CornerMsg::Toasts);
    }
}

fn corner() -> Desk<Corner> {
    Desk::new(Corner { toasts: Toasts::new(Locale::new("pl")), back: 0 })
}

#[test]
fn good_news_goes_away_and_bad_news_waits() {
    let mut desk = corner();
    desk.send(CornerMsg::Say(Say::good("Zapisane")));
    desk.send(CornerMsg::Say(Say::good("Zapisane")));
    desk.send(CornerMsg::Say(Say::bad("Nie zapisano")));
    assert_eq!(desk.words("tv-toast"), ["Zapisane ×2", "Nie zapisano"]);
    // Time over, then the way out.
    desk.wait();
    desk.wait();
    assert_eq!(desk.words("tv-toast"), ["Nie zapisano"]);
}

#[test]
fn news_under_the_pointer_stays_until_the_pointer_goes_away() {
    let mut desk = corner();
    desk.send(CornerMsg::Say(Say::good("Zapisane")));
    let line = desk.paper.having("tv-toast__line")[0];
    assert!(desk.event(line, On::Hover, Event::default()));
    desk.wait();
    desk.wait();
    assert_eq!(desk.words("tv-toast"), ["Zapisane"]);
    assert!(desk.event(line, On::Hover, Event { phase: Phase::Cancel, ..Event::default() }));
    desk.wait();
    desk.wait();
    assert!(desk.words("tv-toast").is_empty());
}

#[test]
fn what_was_removed_comes_back_once_and_only_for_the_news_that_was_pressed() {
    let mut desk = corner();
    for _ in 0..2 {
        desk.send(CornerMsg::Say(Say::good("Usunięto wiersz").does("Cofnij", Box::new(CornerMsg::Back))));
    }
    assert_eq!(desk.words("tv-toast").len(), 2, "each has its own way back");
    let back = desk.paper.having("tv-toast__do")[0];
    desk.press(back);
    desk.press(back);
    assert_eq!(desk.control.back, 1);
    for at in 0..4 {
        desk.send(CornerMsg::Say(Say::bad(format!("Błąd {at}"))));
    }
    desk.wait();
    assert_eq!(desk.words("tv-toast"), ["Błąd 1", "Błąd 2", "Błąd 3"], "three at most");
}

// ---- tabs --------------------------------------------------------------------

struct Parts(Str);

impl Control for Parts {
    type Msg = Str;

    fn view(&self) -> Node<Str> {
        tabs("Części", &[Tab::new("data", "Dane"), Tab::new("access", "Dostęp").count(1200), Tab::new("quality", "Jakość").off("Włączy administrator")], &self.0, |id| id)
    }

    fn update(&mut self, message: Str, _: &mut Cx<Str>) {
        self.0 = message;
    }
}

#[test]
fn the_line_goes_under_the_tab_that_was_pressed() {
    let mut desk = Desk::new(Parts("data".into()));
    let (line, access, quality) = (desk.paper.having("tv-tabs__line")[0], desk.says("tv-tab", "Dostęp"), desk.says("tv-tab", "Jakość"));
    assert_eq!(desk.paper.attr(access, "tabindex"), "-1");
    desk.press(access);
    assert_eq!(desk.paper.words_of_place(line, "over"), "Name(\"access\")");
    assert_eq!((desk.paper.attr(access, "aria-selected"), desk.paper.attr(access, "tabindex")), ("true", "0"));
    assert_eq!(desk.live.beside(line, &"access".into()), Some(access));
    assert!(!desk.event(quality, On::Press, Event::default()));
    assert_eq!(desk.paper.attr(quality, "title"), "Włączy administrator");
}

// ---- things and the menu of a button -----------------------------------------

/// What was done last, and whether the menu is open.
struct Shelf(Str, bool);

impl Control for Shelf {
    type Msg = Str;

    fn view(&self) -> Node<Str> {
        let button = |says: &str| Button::new(says).small().sends(says.into());
        boxed("")
            .child(things("Dodatki", [
                Thing::new("notes", boxed("tv-tile"), "Notatki", "Wspólne notatki").opens("open".into()).does([button("Aktualizuj")]),
                Thing::new("host", boxed("tv-tile"), "Serwer", "").state(text("", "gotowy")),
            ]))
            .maybe(self.1.then(|| menu("more", "Więcej", "close".into()).child(parts::item(Some("copy"), "Zrób kopię", "").sends(On::Press, "copy".into()))))
    }

    fn update(&mut self, message: Str, _: &mut Cx<Str>) {
        self.1 = &*message == "more";
        self.0 = message;
    }
}

#[test]
fn a_thing_opens_by_its_name_and_its_button_does_something_else() {
    let mut desk = Desk::new(Shelf("".into(), false));
    let (notes, host) = (desk.says("tv-thing", "Notatki"), desk.says("tv-thing", "Serwer"));
    desk.press(desk.says("tv-thing__name", "Notatki"));
    assert_eq!(&*desk.control.0, "open");
    desk.press(desk.says("tv-btn", "Aktualizuj"));
    assert_eq!(&*desk.control.0, "Aktualizuj");
    assert!(desk.paper.has(notes, "is-open") && !desk.paper.has(host, "is-open"));
    assert!(!desk.event(desk.says("tv-thing__name", "Serwer"), On::Press, Event::default()), "nothing opens");
    assert_eq!(desk.words("tv-thing__says"), ["Wspólne notatki"], "no empty line under a name");
}

#[test]
fn a_menu_goes_away_after_a_choice_and_after_a_press_beside_it() {
    let mut desk = Desk::new(Shelf("".into(), false));
    desk.send("more".into());
    assert_eq!(desk.paper.attr(desk.paper.having("tv-pop--menu")[0], "anchor"), "more");
    desk.press(desk.says("tv-item", "Zrób kopię"));
    assert_eq!((&*desk.control.0, desk.paper.having("tv-pop--menu").len()), ("copy", 0));
    desk.send("more".into());
    assert!(desk.event(desk.paper.having("tv-pop--menu")[0], On::Dismiss, Event::default()));
    assert!(desk.paper.having("tv-pop--menu").is_empty());
}

/// A list with the chosen one beside it.
struct Two {
    wide: f64,
    chosen: bool,
}

#[derive(Clone, Debug)]
enum TwoMsg {
    Wide(f64),
    Choose(bool),
}

impl Control for Two {
    type Msg = TwoMsg;

    fn view(&self) -> Node<TwoMsg> {
        let list = parts::item(None, "Kolejka", "").sends(On::Press, TwoMsg::Choose(true));
        let about = self.chosen.then(|| Window::new("one", "Kolejka").child(text("", "Szczegóły")));
        let (body, over) = beside(&Locale::new("pl"), self.wide, list, Some(text("rest", "Wszystkie")), about, TwoMsg::Wide, TwoMsg::Choose(false));
        boxed("").child(body).maybe(over)
    }

    fn update(&mut self, message: TwoMsg, _: &mut Cx<TwoMsg>) {
        match message {
            TwoMsg::Wide(wide) => self.wide = wide,
            TwoMsg::Choose(chosen) => self.chosen = chosen,
        }
    }
}

#[test]
fn the_chosen_one_stands_beside_the_list_or_comes_over_it() {
    let mut desk = Desk::new(Two { wide: 0.0, chosen: false });
    let sized = |desk: &mut Desk<Two>, width| {
        let place = desk.paper.having("tv-split-box")[0];
        desk.event(place, On::Resize, Event { width, ..Event::default() });
    };
    sized(&mut desk, 1_100.0);
    // About all of them, and nothing to close.
    assert_eq!(desk.words("rest"), ["Wszystkie"]);
    assert!(desk.paper.having("tv-window").is_empty());
    // What was chosen takes that place.
    desk.press(desk.says("tv-item", "Kolejka"));
    assert_eq!(desk.words("tv-window__title"), ["Kolejka"]);
    assert!(desk.paper.having("is-beside").len() == 1 && desk.paper.having("rest").is_empty());
    desk.press(desk.paper.having("tv-btn")[0]);
    assert_eq!(desk.words("rest"), ["Wszystkie"]);
    // On a phone it comes over them both.
    sized(&mut desk, 366.0);
    desk.press(desk.says("tv-item", "Kolejka"));
    desk.wait();
    assert!(desk.paper.having("is-beside").is_empty() && desk.paper.having("rest").len() == 1);
    assert_eq!(desk.words("tv-window__title"), ["Kolejka"]);
    // Turned on its side, it goes back beside the list.
    sized(&mut desk, 1_100.0);
    assert_eq!(desk.paper.having("is-beside").len(), 1);
}
