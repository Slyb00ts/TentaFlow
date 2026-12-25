// =============================================================================
// File: tentaflow-view-web/src/gallery.rs
// Purpose: The rest of the catalogue: files, dictation, news and the head of a
//          screen. Nothing leaves the page: sending a file and hearing a voice
//          are played here, by the clock, in the place of the real owner.
// =============================================================================

use tentaflow_view::calendar::CalendarMsg;
use tentaflow_view::data::{Field, FieldKind, Taken, Tone, Value, Wants};
use tentaflow_view::files::{Files, FilesMsg, Stage, Went};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::frame::Family;
use tentaflow_view::head::{tabs, trail, Head, Tab};
use tentaflow_view::node::{boxed, text};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::toasts::{Toasts, ToastsMsg};
use tentaflow_view::voice::{Dictation, Hears, VoiceMsg};
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Say, Str, Told};

use crate::agenda::Agenda;
use crate::boards::{Boards, BoardsMsg};
use crate::cards::{Cards, CardsMsg};
use crate::charts::{Charts, ChartsMsg};
use crate::codes::{Codes, CodesMsg};
use crate::consoles::{Consoles, ConsolesMsg};
use crate::maps::{Maps, MapsMsg};
use crate::outcomes::{Outcomes, OutcomesMsg};
use crate::calls::{Calls, CallsMsg};
use crate::entries::{Entries, EntriesMsg};
use crate::quantum::{Quantum, QuantumMsg};
use crate::notes::{Notes, NotesMsg};
use crate::versions::{Versions, VersionsMsg};
use crate::talks::{Talks, TalksMsg};

const TICK_MS: u32 = 90;
/// A sentence comes after this many ticks.
const SENTENCE: u32 = 42;
const SAID: [&str; 4] = ["Aparat w pracowni nr 2 nie zapisuje obrazów od rana.", "Technik dzwonił do serwisu o ósmej.", "Badania pilne przejmuje pracownia nr 1.", "Prosimy o informację, kiedy przyjedzie serwis."];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Files,
    Voice,
    News,
    Heads,
    Talks,
    Charts,
    Cards,
    States,
    Boards,
    Agenda,
    Notes,
    Code,
    Versions,
    Console,
    Maps,
    Quantum,
    Outcomes,
    Calls,
    Entries,
}

impl Page {
    pub fn named(name: &str) -> Option<Page> {
        Some(match name {
            "files" => Page::Files,
            "voice" => Page::Voice,
            "news" => Page::News,
            "heads" => Page::Heads,
            "talk" => Page::Talks,
            "charts" => Page::Charts,
            "cards" => Page::Cards,
            "states" => Page::States,
            "boards" => Page::Boards,
            "agenda" => Page::Agenda,
            "notes" => Page::Notes,
            "code" => Page::Code,
            "versions" => Page::Versions,
            "console" => Page::Console,
            "maps" => Page::Maps,
            "quantum" => Page::Quantum,
            "outcomes" => Page::Outcomes,
            "call" => Page::Calls,
            "login" => Page::Entries,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug)]
pub enum GalleryMsg {
    Sent(FilesMsg),
    Models(FilesMsg),
    One(FormMsg),
    Note(VoiceMsg),
    Speak(FormMsg),
    Paused(VoiceMsg),
    Denied(VoiceMsg),
    Tick,
    Toasts(ToastsMsg),
    News(usize),
    Back,
    Tab(Str),
    Small(usize),
    Fold(usize),
    Act(&'static str),
    Talks(TalksMsg),
    Charts(ChartsMsg),
    Cards(CardsMsg),
    Boards(BoardsMsg),
    Agenda(CalendarMsg),
    Notes(NotesMsg),
    Code(CodesMsg),
    Versions(VersionsMsg),
    Consoles(ConsolesMsg),
    Maps(MapsMsg),
    Quantum(QuantumMsg),
    Outcomes(OutcomesMsg),
    Calls(CallsMsg),
    Entries(EntriesMsg),
}

/// A file that is being sent in the picture of it.
struct Way {
    /// Which of the two lists.
    models: bool,
    id: u64,
    size: f64,
    ticks: u32,
}

pub struct Gallery {
    page: Page,
    locale: Locale,
    sent: Nested<Files>,
    models: Nested<Files>,
    ways: Vec<Way>,
    one: Form,
    note: Nested<Dictation>,
    said: Vec<&'static str>,
    speak: Form,
    paused: Nested<Dictation>,
    denied: Nested<Dictation>,
    ticks: u32,
    /// Ticks the note, and the field, has been listening for.
    heard: (u32, u32),
    ticking: bool,
    toasts: Toasts<GalleryMsg>,
    removed: bool,
    tab: Str,
    small: usize,
    folds: [bool; 2],
    talks: Talks,
    charts: Charts,
    cards: Cards,
    boards: Boards,
    agenda: Agenda,
    notes: Notes,
    code: Codes,
    versions: Versions,
    consoles: Consoles,
    maps: Maps,
    quantum: Quantum,
    outcomes: Outcomes,
    calls: Calls,
    entries: Entries,
}

/// The page of the catalogue holds the picture; in one file it has no address.
fn logo() -> String {
    web_sys::window().and_then(|own| own.document()).and_then(|own| own.get_element_by_id("logo")).and_then(|own| own.get_attribute("src")).unwrap_or_default()
}

fn sample(name: &str, size: f64) -> Taken {
    Taken { ticket: u32::MAX, name: name.into(), path: "".into(), size, kind: "".into(), picture: None, is_folder: false }
}

fn one_file() -> Vec<Field> {
    vec![
        Field::new("name", "Nazwa", FieldKind::Text).required(),
        Field::new("key", "Certyfikat", FieldKind::File(Wants::ends(&["pem", "crt"]).most(1e6))).required().hint("Wybierz plik certyfikatu"),
        Field::new("chain", "Certyfikaty pośrednie", FieldKind::File(Wants::ends(&["pem", "crt"]).most(1e6))).about("Tylko gdy wystawca ich wymaga."),
        Field::new("logo", "Znak oddziału", FieldKind::File(Wants::pictures().most(20e6))),
    ]
}

/// Loudness of somebody who talks, stops for breath and talks again.
fn loudness(tick: u32) -> f32 {
    let at = f64::from(tick);
    let breath = if tick % SENTENCE > SENTENCE - 8 { 0.08 } else { 1.0 };
    ((at * 0.9).sin().abs() * (at * 0.37 + 1.0).cos().abs() * 0.75 + (at * 2.3).sin().abs() * 0.25) as f32 * breath
}

impl Gallery {
    pub fn new(page: Page, locale: Locale) -> Gallery {
        let megabyte = 1e6;
        let tables = Files::new(Wants::ends(&["csv", "parquet", "xlsx"]).most(2e9).many(), locale.clone())
            .with(sample("dawki-2026-12.parquet", 48.0 * megabyte), Stage::Sending, 31.0 * megabyte, "")
            .with(sample("pacjenci-pseudonimy.csv", 12.4 * megabyte), Stage::Done, 0.0, "41 208 wierszy")
            .with(sample("aparaty.xlsx", 0.8 * megabyte), Stage::Failed { why: "Arkusz 2 nie ma nagłówków kolumn".into(), again: true }, 0.0, "");
        let models = Files::new(Wants::any().folder(), locale.clone())
            .with(sample("model-00001-of-00003.safetensors", 4900.0 * megabyte), Stage::Done, 0.0, "")
            .with(sample("model-00002-of-00003.safetensors", 4900.0 * megabyte), Stage::Sending, 2100.0 * megabyte, "")
            .with(sample("model-00003-of-00003.safetensors", 3700.0 * megabyte), Stage::Waiting, 0.0, "")
            .with(sample("tokenizer.json", 7.0 * megabyte), Stage::Checking, 0.0, "")
            .at_once(1);
        let way = |models, id, size| Way { models, id, size, ticks: 0 };
        let mut one = Form::new("one", one_file().into(), locale.clone()).with("name", Value::Text("Certyfikat serwera".into())).with("key", Value::Text("szpital-2026.pem".into()));
        one.refuse("chain", "Tego pliku nie można dodać. Można: PEM lub CRT".into());
        let spoken = vec![Field::new("title", "Tytuł", FieldKind::Text).spoken().required(), Field::new("what", "Opis zgłoszenia", FieldKind::Long).spoken().hint("Napisz albo podyktuj")];
        let mut gallery = Gallery {
            page,
            sent: Nested::new("sent", tables),
            models: Nested::new("models", models),
            ways: vec![way(false, 1, 48.0 * megabyte), way(true, 2, 4900.0 * megabyte)],
            one,
            note: Nested::new("note", Dictation::new(locale.clone())),
            said: Vec::new(),
            speak: Form::new("speak", spoken.into(), locale.clone()).with("title", Value::Text("Awaria tomografu".into())),
            paused: Nested::new("paused", Dictation::new(locale.clone()).small()),
            denied: Nested::new("denied", Dictation::new(locale.clone())),
            ticks: 0,
            heard: (0, 0),
            ticking: false,
            toasts: Toasts::new(locale.clone()),
            removed: false,
            tab: "data".into(),
            small: 1,
            folds: [true, false],
            charts: Charts::new(locale.clone(), locale.present().unwrap_or(0)),
            cards: Cards::new(locale.clone(), locale.present().unwrap_or(0)),
            boards: Boards::new(locale.clone(), locale.present().unwrap_or(0)),
            notes: Notes::new(locale.clone()),
            code: Codes::new(locale.clone()),
            versions: Versions::new(locale.clone()),
            consoles: Consoles::new(locale.clone()),
            maps: Maps::new(locale.clone()),
            quantum: Quantum::new(locale.clone()),
            outcomes: Outcomes::new(locale.clone()),
            calls: Calls::new(locale.clone(), || js_sys::Date::now() as i64),
            entries: Entries::new(&logo(), locale.clone()),
            agenda: Agenda::new(locale.clone(), locale.present().unwrap_or(0)),
            talks: Talks::new(locale.clone(), locale.present().unwrap_or(0)),
            locale,
        };
        gallery.begin();
        gallery
    }

    /// Brings what is only shown to the moment it is shown at.
    fn begin(&mut self) {
        let mut cx = Cx::default();
        for tick in 0..46 {
            self.paused.update(VoiceMsg::Heard { level: loudness(tick), ms: 63_000.0 }, &mut cx, GalleryMsg::Paused);
        }
        self.paused.update(VoiceMsg::Pause, &mut cx, GalleryMsg::Paused);
        self.paused.update(VoiceMsg::Now(Hears::Listening), &mut cx, GalleryMsg::Paused);
        self.paused.update(VoiceMsg::Pause, &mut cx, GalleryMsg::Paused);
        self.denied.update(VoiceMsg::Now(Hears::Denied), &mut cx, GalleryMsg::Denied);
        cx.inside(GalleryMsg::Speak, |cx| self.speak.update(FormMsg::Speak("what".into()), cx));
    }

    fn plays(&self) -> bool {
        match self.page {
            Page::Files => !self.ways.is_empty(),
            Page::Voice => true,
            _ => false,
        }
    }

    fn tick_on(&mut self, cx: &mut Cx<GalleryMsg>) {
        if !self.ticking && self.plays() {
            self.ticking = true;
            cx.after(TICK_MS, GalleryMsg::Tick);
        }
    }

    fn told(&mut self, models: bool, told: Vec<Told>) {
        for (name, data) in told {
            let number = |field: &str| data.iter().find(|(own, _)| &**own == field).and_then(|(_, value)| value.number()).unwrap_or(0.0);
            let id = number("id") as u64;
            match name {
                "send" => self.ways.push(Way { models, id, size: number("size"), ticks: 0 }),
                "stop" => self.ways.retain(|way| (way.models, way.id) != (models, id)),
                _ => {}
            }
        }
    }

    fn send_on(&mut self, cx: &mut Cx<GalleryMsg>) {
        for at in (0..self.ways.len()).rev() {
            let way = &mut self.ways[at];
            way.ticks += 1;
            // The first two are half way when the page opens.
            let (from, all) = match (way.models, way.id) {
                (false, 1) => (0.646, 240.0),
                (true, 2) => (0.43, 480.0),
                _ => (0.0, 46.0),
            };
            let share = from + f64::from(way.ticks) / all;
            let went = if share < 1.0 {
                Went::Sent(way.size * share)
            } else if share < 1.0 + 9.0 / all {
                Went::Checking
            } else {
                Went::Done("".into())
            };
            let (models, id, over) = (way.models, way.id, matches!(went, Went::Done(_)));
            if over {
                self.ways.remove(at);
            }
            let message = FilesMsg::Went(id, went);
            let told = if models { self.models.update(message, cx, GalleryMsg::Models) } else { self.sent.update(message, cx, GalleryMsg::Sent) };
            self.told(models, told);
        }
    }

    fn hear_on(&mut self, cx: &mut Cx<GalleryMsg>) {
        let level = loudness(self.ticks);
        if self.note.control.now() != Hears::Paused {
            self.heard.0 += 1;
            let at = self.heard.0;
            let mut tell = |message| self.note.update(message, cx, GalleryMsg::Note);
            tell(VoiceMsg::Heard { level, ms: f64::from(at * TICK_MS) });
            match at % SENTENCE {
                8 => drop(tell(VoiceMsg::Now(Hears::Listening))),
                36 => drop(tell(VoiceMsg::Now(Hears::Recognizing))),
                0 => {
                    if at / SENTENCE % 5 == 3 {
                        tell(VoiceMsg::Command("paragraph".into()));
                    } else {
                        tell(VoiceMsg::CanUndo(true));
                        self.said.push(SAID[self.said.len() % SAID.len()]);
                    }
                }
                _ => {}
            }
        }
        self.heard.1 += 1;
        let at = self.heard.1;
        let mut say = |message| cx.inside(GalleryMsg::Speak, |cx| self.speak.update(message, cx));
        say(FormMsg::Voice(VoiceMsg::Heard { level, ms: f64::from(at * TICK_MS) }));
        match at % SENTENCE {
            8 => say(FormMsg::Voice(VoiceMsg::Now(Hears::Listening))),
            36 => say(FormMsg::Voice(VoiceMsg::Now(Hears::Recognizing))),
            0 if (at / SENTENCE) as usize <= SAID.len() => say(FormMsg::Said(SAID[(at / SENTENCE) as usize - 1].into())),
            _ => {}
        }
        cx.draw = true;
    }

    // ---- view -----------------------------------------------------------------

    fn files(&self) -> Node<GalleryMsg> {
        parts::stack([
            text("tv-hint", "Przeciągnij tu swoje pliki albo je wybierz. To podgląd: nic nie jest wysyłane, postęp jest odegrany."),
            parts::beside(420, [
                parts::card("Wgrywanie plików".into(), None).child(self.sent.view(GalleryMsg::Sent)),
                parts::card("Folder albo wiele plików".into(), None).child(self.models.view(GalleryMsg::Models)),
                parts::card("Plik w formularzu".into(), None).child(self.one.view(None).map(GalleryMsg::One)),
            ]),
        ])
    }

    fn voice(&self) -> Node<GalleryMsg> {
        let written = if self.said.is_empty() { "Tekst pojawia się tutaj, zdanie po zdaniu.".to_owned() } else { self.said.join(" ") };
        parts::stack([
            text("tv-hint", "To podgląd: mikrofon jest wyłączony, głos i rozpoznany tekst są odegrane."),
            parts::card("Dyktowanie do notatki".into(), None).child(text(if self.said.is_empty() { "tv-hint" } else { "" }, written)).child(self.note.view(GalleryMsg::Note)),
            parts::beside(420, [
                parts::card("Dyktowanie w polu formularza".into(), None).child(self.speak.view(None).map(GalleryMsg::Speak)),
                parts::card("Pauza i brak mikrofonu".into(), None).child(self.paused.view(GalleryMsg::Paused)).child(self.denied.view(GalleryMsg::Denied)),
            ]),
        ])
    }

    fn news(&self) -> Node<GalleryMsg> {
        let show = |label: &str, glyph, at| Button::new(label.to_owned()).icon(glyph).sends(GalleryMsg::News(at));
        let bare = parts::line(
            [("Odśwież dane", "refresh"), ("Pobierz jako CSV", "download"), ("Udostępnij", "share"), ("Kto to zmieniał", "history"), ("Więcej", "more")]
                .map(|(says, glyph)| Button::new(says).icon(glyph).bare().sends(GalleryMsg::Act("Naciśnięto przycisk"))),
        );
        parts::beside(420, [
            parts::card("Powiadomienia".into(), None)
                .child(text("tv-window__says", "Dobra wiadomość znika sama, zła czeka, aż ktoś ją zamknie. Najechanie myszą zatrzymuje czas. Ta sama wiadomość nie pojawia się drugi raz, tylko dostaje licznik."))
                .child(parts::line([show("Zapisane", "check", 0), show("Usunięcie z cofaniem", "trash", 1), show("Błąd", "alert", 2), show("Uwaga", "warning", 3)]))
                .child(parts::state(if self.removed { Tone::Bad } else { Tone::Good }, if self.removed { "Tabela „dawki” jest usunięta".into() } else { "Tabela „dawki” istnieje".into() })),
            parts::card("Podpowiedzi".into(), None)
                .child(text("tv-window__says", "Najedź na przycisk albo przejdź do niego klawiszem Tab."))
                .child(bare),
        ])
    }

    fn heads(&self) -> Node<GalleryMsg> {
        let act = GalleryMsg::Act;
        let all = [Tab::new("data", "Dane").icon("table"), Tab::new("columns", "Kolumny").icon("columns").count(6), Tab::new("access", "Dostęp").icon("users").count(4), Tab::new("history", "Historia").icon("history"), Tab::new("quality", "Jakość").icon("gauge").off("Włączy administrator")];
        let says = match &*self.tab {
            "columns" => "Sześć kolumn tabeli: nazwy, rodzaje i opisy.",
            "access" => "Kto może czytać i zmieniać tę tabelę.",
            "history" => "Każda zmiana z datą i osobą.",
            _ => "Tu zaczyna się treść ekranu. Na telefonie zostaje jeden krok wstecz, a przyciski dostają własny rząd.",
        };
        let head = Head::new("badania")
            .about("Jeden wiersz to jedno badanie obrazowe")
            .icon("table", Family::Data)
            .state(parts::state(Tone::Good, "aktualne".into()))
            .trail(trail("Gdzie jestem", &[("Tabele i zapytania".into(), act("Tabele i zapytania")), ("onkologia".into(), act("onkologia"))], "badania".into()))
            .does([
                Button::new("Więcej").icon("more").bare().weight(Weight::Quiet).sends(act("Więcej")),
                Button::new("Pobierz").icon("download").sends(act("Pobierz")),
                Button::new("Zapytaj o tabelę").icon("play").weight(Weight::Main).sends(act("Zapytaj")),
            ])
            .tabs(tabs("Części tabeli", &all, &self.tab, GalleryMsg::Tab));
        let plain = Head::new("Raport tygodniowy").icon("file-text", Family::Work).about("Wysyłany w poniedziałki o 7:00").does([Button::new("Uruchom teraz").icon("play").sends(act("Uruchom"))]);
        let small = parts::switcher("Widok".into(), [("table", "Tabela"), ("list", "Lista"), ("bar-chart", "Wykres"), ("pin", "Mapa")].into_iter().enumerate().map(|(at, (glyph, name))| (Some(glyph), name.into(), at == self.small, GalleryMsg::Small(at))));
        let settings = parts::facts([("Pamięć na zapytanie".into(), text("", "4 GB")), ("Najdłuższy czas".into(), text("", "5 min")), ("Kopie danych".into(), text("", "2"))]);
        let technical = parts::facts([("Plik".into(), text("tv-mono", "onkologia/badania/v12")), ("Wierszy".into(), text("", "1 284 006"))]);
        parts::stack([
            parts::card("Nagłówek ekranu z zakładkami".into(), None).child(head.node()).child(boxed("").key(self.tab.clone()).child(text("tv-window__says", says))),
            parts::beside(420, [
                parts::card("Nagłówek bez zakładek i wybór widoku".into(), None).child(plain.node()).child(parts::line([small])),
                parts::card("Zwijana część".into(), None)
                    .child(parts::fold("Ustawienia zaawansowane".into(), "3 zmienione".into(), self.folds[0], GalleryMsg::Fold(0), settings))
                    .child(parts::fold("Szczegóły techniczne".into(), "".into(), self.folds[1], GalleryMsg::Fold(1), technical))
                    .child(parts::or("albo".into()))
                    .child(parts::line([Button::new("Przywróć ustawienia domyślne").small().sends(act("Przywrócono"))])),
            ]),
        ])
    }

    fn show_news(&mut self, at: usize, cx: &mut Cx<GalleryMsg>) {
        cx.say(match at {
            0 => Say::good("Zapisane"),
            1 => {
                self.removed = true;
                Say::new(Tone::Plain, "Usunięto tabelę „dawki”").does(self.locale.t("undo"), GalleryMsg::Back)
            }
            2 => Say::bad("Nie zapisano").says("Tabela „badania” już istnieje. Wybierz inną nazwę."),
            _ => Say::new(Tone::Warn, "Kończy się miejsce").says("Zostało 6% na dysku z obrazami."),
        });
    }
}

impl Control for Gallery {
    type Msg = GalleryMsg;

    fn view(&self) -> Node<GalleryMsg> {
        boxed("tv-gallery")
            .child(match self.page {
                Page::Files => self.files(),
                Page::Voice => self.voice(),
                Page::News => self.news(),
                Page::Heads => self.heads(),
                Page::Talks => self.talks.view().map(GalleryMsg::Talks),
                Page::Charts => self.charts.view().map(GalleryMsg::Charts),
                Page::Cards => self.cards.cards().map(GalleryMsg::Cards),
                Page::States => self.cards.states().map(GalleryMsg::Cards),
                Page::Boards => self.boards.view().map(GalleryMsg::Boards),
                Page::Agenda => self.agenda.view().map(GalleryMsg::Agenda),
                Page::Notes => self.notes.view().map(GalleryMsg::Notes),
                Page::Code => self.code.view().map(GalleryMsg::Code),
                Page::Versions => self.versions.view().map(GalleryMsg::Versions),
                Page::Console => self.consoles.view().map(GalleryMsg::Consoles),
                Page::Maps => self.maps.view().map(GalleryMsg::Maps),
                Page::Quantum => self.quantum.view().map(GalleryMsg::Quantum),
                Page::Outcomes => self.outcomes.view().map(GalleryMsg::Outcomes),
                Page::Calls => self.calls.view().map(GalleryMsg::Calls),
                Page::Entries => self.entries.view().map(GalleryMsg::Entries),
            })
            .child(self.toasts.view(GalleryMsg::Toasts))
    }

    fn update(&mut self, message: GalleryMsg, cx: &mut Cx<GalleryMsg>) {
        match message {
            GalleryMsg::Sent(message) => {
                let told = self.sent.update(message, cx, GalleryMsg::Sent);
                self.told(false, told);
            }
            GalleryMsg::Models(message) => {
                let told = self.models.update(message, cx, GalleryMsg::Models);
                self.told(true, told);
            }
            GalleryMsg::One(message) => cx.inside(GalleryMsg::One, |cx| self.one.update(message, cx)),
            GalleryMsg::Note(message) => {
                for (name, _) in self.note.update(message, cx, GalleryMsg::Note) {
                    match name {
                        "undo" => {
                            self.said.pop();
                            let can = !self.said.is_empty();
                            self.note.update(VoiceMsg::CanUndo(can), cx, GalleryMsg::Note);
                        }
                        "stop" => cx.say(Say::good("Zakończono dyktowanie").says("W podglądzie zaczyna się od nowa.")),
                        _ => {}
                    }
                }
            }
            GalleryMsg::Speak(message) => {
                if matches!(message, FormMsg::Speak(_)) {
                    self.heard.1 = 0;
                }
                cx.inside(GalleryMsg::Speak, |cx| self.speak.update(message, cx));
            }
            GalleryMsg::Paused(message) => drop(self.paused.update(message, cx, GalleryMsg::Paused)),
            GalleryMsg::Denied(message) => {
                let told = self.denied.update(message, cx, GalleryMsg::Denied);
                if !told.is_empty() {
                    self.denied.update(VoiceMsg::Now(Hears::Denied), cx, GalleryMsg::Denied);
                }
            }
            GalleryMsg::Tick => {
                self.ticking = false;
                self.ticks += 1;
                match self.page {
                    Page::Files => self.send_on(cx),
                    Page::Talks => cx.inside(GalleryMsg::Talks, |cx| self.talks.update(TalksMsg::Tick, cx)),
                    Page::Charts => cx.inside(GalleryMsg::Charts, |cx| self.charts.begin(cx)),
                    Page::Cards | Page::States => cx.inside(GalleryMsg::Cards, |cx| self.cards.begin(cx)),
                    Page::Console => cx.inside(GalleryMsg::Consoles, |cx| self.consoles.begin(cx)),
                    Page::Maps => cx.inside(GalleryMsg::Maps, |cx| self.maps.begin(cx)),
                    Page::Quantum => cx.inside(GalleryMsg::Quantum, |cx| self.quantum.begin(cx)),
                    Page::Outcomes => cx.inside(GalleryMsg::Outcomes, |cx| self.outcomes.begin(cx)),
                    Page::Calls => cx.inside(GalleryMsg::Calls, |cx| self.calls.begin(cx)),
                    Page::Boards | Page::Agenda | Page::Notes | Page::Code | Page::Versions | Page::Entries => {}
                    _ => self.hear_on(cx),
                }
            }
            GalleryMsg::Toasts(message) => {
                if let Some(message) = self.toasts.update(message, cx, GalleryMsg::Toasts) {
                    self.update(message, cx);
                }
            }
            GalleryMsg::News(at) => self.show_news(at, cx),
            GalleryMsg::Back => self.removed = false,
            GalleryMsg::Tab(id) => self.tab = id,
            GalleryMsg::Small(at) => self.small = at,
            GalleryMsg::Fold(at) => self.folds[at] = !self.folds[at],
            GalleryMsg::Talks(message) => cx.inside(GalleryMsg::Talks, |cx| self.talks.update(message, cx)),
            GalleryMsg::Charts(message) => cx.inside(GalleryMsg::Charts, |cx| self.charts.update(message, cx)),
            GalleryMsg::Code(message) => cx.inside(GalleryMsg::Code, |cx| self.code.update(message, cx)),
            GalleryMsg::Versions(message) => cx.inside(GalleryMsg::Versions, |cx| self.versions.update(message, cx)),
            GalleryMsg::Consoles(message) => cx.inside(GalleryMsg::Consoles, |cx| self.consoles.update(message, cx)),
            GalleryMsg::Maps(message) => cx.inside(GalleryMsg::Maps, |cx| self.maps.update(message, cx)),
            GalleryMsg::Quantum(message) => cx.inside(GalleryMsg::Quantum, |cx| self.quantum.update(message, cx)),
            GalleryMsg::Outcomes(message) => cx.inside(GalleryMsg::Outcomes, |cx| self.outcomes.update(message, cx)),
            GalleryMsg::Calls(message) => cx.inside(GalleryMsg::Calls, |cx| self.calls.update(message, cx)),
            GalleryMsg::Entries(message) => cx.inside(GalleryMsg::Entries, |cx| self.entries.update(message, cx)),
            GalleryMsg::Notes(message) => cx.inside(GalleryMsg::Notes, |cx| self.notes.update(message, cx)),
            GalleryMsg::Agenda(message) => cx.inside(GalleryMsg::Agenda, |cx| self.agenda.update(message, cx)),
            GalleryMsg::Boards(message) => cx.inside(GalleryMsg::Boards, |cx| self.boards.update(message, cx)),
            GalleryMsg::Cards(message) => cx.inside(GalleryMsg::Cards, |cx| self.cards.update(message, cx)),
            GalleryMsg::Act(says) => cx.say(Say::new(Tone::Info, says)),
        }
        self.toasts.gather(cx, GalleryMsg::Toasts);
        self.tick_on(cx);
    }
}
