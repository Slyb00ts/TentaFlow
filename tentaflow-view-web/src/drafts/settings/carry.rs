// =============================================================================
// File: tentaflow-view-web/src/drafts/settings/carry.rs
// Purpose: Taking the settings to another server of the hospital, and taking all
//          data to another system.
// =============================================================================

use std::rc::Rc;

use tentaflow_view::busy::{self, Doing};
use tentaflow_view::data::{Choice, Field, FieldKind, Id, Memory, Tone, Value, Wants};
use tentaflow_view::files::{Files, FilesMsg};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::grid::{self, Column, Grid, Options, Role, Select, View};
use tentaflow_view::node::{boxed, text};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::settings::{line, lines};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::{question, Size, Window};
use tentaflow_view::{Control, Cx, Effect, Locale, Nested, Node, Say, Str};

use super::folders::{Folders, FoldersMsg};
use super::{on, Part, ANSWER_MS, HERE, MINUTE};

/// What goes to a file with settings, and how many of each there are.
const SETTINGS: [(&str, &str, usize); 8] = [("flows", "Przepływy", 24), ("processes", "Procesy", 9), ("prompts", "Prompty", 31), ("topics", "Topiki i wzory wiadomości", 17), ("bridges", "Mostki do innych systemów", 3), ("systems", "Systemy zewnętrzne", 5), ("schedules", "Harmonogramy", 7), ("models", "Nazwy modeli i ich przepływy", 6)];

/// What is taken to another system: its name, what it is, its picture and size.
const DATA: [(&str, &str, &str, f64); 11] = [
    ("Ludzie i role", "konta bez haseł, uprawnienia i działy", "users", 2.4e6),
    ("Ustawienia i słowniki", "listy wyboru i to, co ustawiono w programie", "settings", 8.1e6),
    ("Przepływy, procesy i sprawy", "schematy i przebieg każdej sprawy", "workflow", 1.9e9),
    ("Dziennik zdarzeń", "kto, co i kiedy zrobił", "audit", 6.4e9),
    ("Wiadomości między systemami", "treść i czas każdej wiadomości", "bus", 41e9),
    ("Projekty i zgłoszenia", "zadania, testy, kod i załączniki", "briefcase", 12e9),
    ("Szablony i dokumenty", "wzory i gotowe pliki", "document", 3.2e9),
    ("Nagrania, obrazy i mapy", "w oryginale, z opisami", "cameras", 2.1e12),
    ("Pliki z Magazynu danych", "w oryginale, ze starszymi wersjami", "database", 310e9),
    ("Dane dodatków", "to, co w nich zapisano", "puzzle", 18e9),
    ("Modele nauczone tutaj", "razem z danymi do ich nauki", "model", 74e9),
];
const STAYS: [(&str, &str, &str); 4] = [
    ("Hasła i klucze", "W nowym systemie każdy ustawi nowe", "key"),
    ("Prywatne rozmowy i notatki 58 osób", "Widzą je tylko ich właściciele", "lock"),
    ("Część spraw ochrony danych", "Treść zadań AI i historia zmian w rejestrach", "shield"),
    ("To, co należy do samego serwera", "Jego ustawienia, pobrane modele i dyski maszyn", "host"),
];
const WHOLE: f64 = 2.57e12;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Page {
    Main,
    /// What a file would change here.
    Preview,
    Loaded,
    Start,
    Goes,
    Paused,
    /// The disk is full.
    Stuck,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Open {
    Nothing,
    Write,
    Read,
    Sure,
    Where,
    Leave,
}

#[derive(Clone, Debug)]
pub enum CarryMsg {
    Main,
    Write,
    What(FormMsg),
    Written,
    Read,
    Files(FilesMsg),
    Seen,
    Grid(grid::Msg),
    Load,
    Word(FormMsg),
    Sure,
    Loaded,
    Start,
    Where,
    Folders(FoldersMsg),
    Take,
    Step,
    Pause,
    Resume,
    Leave,
    Left,
    Path,
    More,
    Close,
}

pub struct Carry {
    locale: Locale,
    now: i64,
    page: Page,
    open: Open,
    what: Form,
    files: Files,
    grid: Nested<Grid>,
    word: Form,
    busy: bool,
    folders: Nested<Folders>,
    share: f64,
    more: bool,
}

fn changes(locale: &Locale) -> Grid {
    let states = [Choice::new("new", "nowe", Tone::Accent), Choice::new("changed", "zmienione", Tone::Info)];
    let mut memory = Memory::new(vec![
        Field::new("name", "Nazwa", FieldKind::Text),
        Field::new("kind", "Co to jest", FieldKind::Text),
        Field::new("state", "Stan", FieldKind::Choice(states.into())),
        Field::new("change", "Zmiana", FieldKind::Text),
    ])
    .tree()
    .read_only();
    let words = |says: &str| if says.is_empty() { Value::Missing } else { Value::Text(says.into()) };
    type Inside<'a> = &'a [(&'a str, &'a str, &'a str)];
    let all: [(&str, &str, &str, Inside); 7] = [
        ("Opis badania", "przepływ", "changed", &[("Blok „Model”, temperatura", "0,2", "0,4"), ("Blok „Zapisz”, topik", "opisy", "opisy-v2"), ("Liczba bloków", "7", "8")]),
        ("Triage zgłoszeń", "przepływ", "new", &[]),
        ("Wypis pacjenta", "proces", "changed", &[("Krok „Akceptacja”, termin", "2 dni", "1 dzień")]),
        ("opisy-v2", "topik", "new", &[]),
        ("Laboratorium (LIS)", "system zewnętrzny", "new", &[]),
        ("Podsumowanie wizyty", "prompt", "changed", &[("Instrukcja dla modelu", "412 znaków", "538 znaków")]),
        ("Raport nocny", "harmonogram", "new", &[]),
    ];
    for (at, (name, kind, state, inside)) in all.iter().enumerate() {
        let id = Id::Text((*name).into());
        memory.push(id.clone(), vec![words(name), words(kind), words(state), Value::Missing]);
        for (nth, (what, now, next)) in inside.iter().enumerate() {
            let own = Id::Text(format!("{at}.{nth}").into());
            memory.push_under(&id, own, vec![words(what), Value::Missing, Value::Missing, words(&format!("{now} → {next}"))]);
        }
    }
    let columns = vec![
        Column::new("name", 260.0).grow(1.4).role(Role::Title),
        Column::new("kind", 160.0).blank().role(Role::Note),
        Column::new("state", 110.0).blank().role(Role::State),
        Column::new("change", 220.0).grow(0.6).blank().role(Role::Fact),
    ];
    let options = Options { label: "Co się zmieni".into(), on_phone: Some(View::Tree), select: Select::Many, tops: true, quiet: true, noun: Some("rzecz|rzeczy|rzeczy".into()), ..Options::default() };
    let mut grid = Grid::new(Rc::new(memory), columns, options, locale.clone());
    grid.feed().open_at_first([Id::Text("Opis badania".into())]);
    grid.choose_all();
    grid
}

impl Carry {
    pub fn new(locale: Locale, now: i64, has: &dyn Fn(&str) -> bool) -> Carry {
        let fields: Vec<Field> = SETTINGS.iter().map(|(id, name, many)| Field::new(id, &format!("{name} ({many})"), FieldKind::Bool)).collect();
        let what = SETTINGS.iter().fold(Form::new("what", fields.into(), locale.clone()), |form, (id, ..)| form.with(id, Value::Bool(true)));
        let word = Form::new("word", vec![Field::new("word", "Wpisz „PROD”, żeby potwierdzić", FieldKind::Text).required()].into(), locale.clone());
        let page = [("preview", Page::Preview), ("loaded", Page::Loaded), ("start", Page::Start), ("goes", Page::Goes), ("paused", Page::Paused), ("stuck", Page::Stuck), ("done", Page::Done)].into_iter().find(|(word, _)| has(word)).map_or(Page::Main, |(_, page)| page);
        let open = [("write", Open::Write), ("read", Open::Read), ("sure", Open::Sure), ("where", Open::Where), ("leave", Open::Leave)].into_iter().find(|(word, _)| has(word)).map_or(Open::Nothing, |(_, open)| open);
        Carry {
            page: if open == Open::Sure { Page::Preview } else if matches!(open, Open::Where) { Page::Start } else { page },
            open,
            what,
            files: Files::new(Wants::ends(&["tfconfig"]).most(20e6), locale.clone()).label("Upuść tu plik z ustawieniami"),
            grid: Nested::new("changes", changes(&locale)),
            word,
            busy: false,
            folders: Nested::new("where", Folders::new("/mnt/usb/przenosiny", locale.clone())),
            share: if has("late") { 0.93 } else { 0.47 },
            more: has("more"),
            now,
            locale,
        }
    }

    fn picture(at: usize) -> Tone {
        Tone::Data((at % 5) as u8 + 1)
    }

    fn main(&self) -> Node<CarryMsg> {
        let l = &self.locale;
        let settings = parts::card("Ustawienia na inny serwer".into(), None)
            .child(text("tv-hint", "Przepływy, procesy, prompty, topiki, mostki, systemy zewnętrzne i harmonogramy. Haseł ani danych w pliku nie ma."))
            .child(lines([
                line("Zapis do pliku", format!("Wybierzesz, co ma w nim być. Ostatnio {}.", l.when(self.now - 9 * 1440 * MINUTE, false)), Button::new("Zapisz").icon("download").sends(CarryMsg::Write)),
                line("Wczytanie z pliku", "Najpierw zobaczysz, co się zmieni.", Button::new("Wczytaj").icon("upload").sends(CarryMsg::Read)),
            ]));
        let about = "Zwykłe pliki w jednym katalogu, do otwarcia bez TentaFlow. Tutaj nic nie zniknie i można dalej pracować.";
        let taking = parts::card("Wszystkie dane do innego systemu".into(), None).child(lines([line("Kopia wszystkich danych", about, Button::new("Zabierz dane").after("chevron-right").sends(CarryMsg::Start))]));
        parts::stack([settings, taking])
    }

    fn preview(&self) -> Node<CarryMsg> {
        let l = &self.locale;
        let many = self.grid.picked().count(7);
        let when = l.when(self.now - 300 * MINUTE, true);
        parts::stack([
            parts::note(Tone::Info, format!("Plik z serwera szpital-test, zapisany {when}").into(), "Nic się jeszcze nie zmieniło. 31 rzeczy jest tu już bez zmian. Obecne wersje przepływów i promptów zostaną w historii.".into(), None),
            self.grid.view(CarryMsg::Grid),
            parts::line([
                boxed("tv-space"),
                Button::new("Anuluj").weight(Weight::Quiet).sends(CarryMsg::Main),
                Button::new(if many == 0 { "Wczytaj zaznaczone".into() } else { format!("Wczytaj zaznaczone ({many})") }).weight(Weight::Main).off(many == 0).busy(self.busy).sends(CarryMsg::Load),
            ]),
        ])
    }

    fn loaded(&self) -> Node<CarryMsg> {
        let todo = |key: &'static str, glyph, name: &'static str, says: &'static str, does: &'static str, to: &'static str| Thing::new(key, parts::tile(glyph, Tone::Warn, ""), name, says).does([Button::new(does).small().sends(if to.is_empty() { CarryMsg::Close } else { CarryMsg::Main })]);
        parts::stack([
            parts::note(Tone::Good, "Wczytano 7 rzeczy".into(), "Trzy z nich trzeba jeszcze uzupełnić, bo tego w pliku nie ma.".into(), None),
            parts::card("Do uzupełnienia".into(), None).child(things("Do uzupełnienia", [
                todo("lis", "link", "Laboratorium (LIS)", "Wpisz hasło i wybierz, kto może jej używać", "Otwórz", ""),
                todo("triage", "workflow", "Triage zgłoszeń", "Wybierz model zamiast „med-mini”, tu go nie ma", "Otwórz", ""),
                todo("wypis", "flow", "Wypis pacjenta", "Nowa wersja czeka jako szkic. Sprawdź ją i opublikuj", "Otwórz", ""),
            ])),
            parts::line([boxed("tv-space"), Button::new("Gotowe").weight(Weight::Main).sends(CarryMsg::Main)]),
        ])
    }

    fn start(&self) -> Node<CarryMsg> {
        let l = &self.locale;
        let takes = things("Co zabieramy", DATA.iter().enumerate().map(|(at, (name, says, glyph, size))| Thing::new(*name, parts::tile(glyph, Carry::picture(at), ""), *name, *says).state(text("tv-hint", l.bytes(*size)))));
        let stays = things("Czego nie zabieramy", STAYS.iter().map(|(name, says, glyph)| Thing::new(*name, parts::tile(glyph, Tone::Plain, ""), *name, *says)));
        parts::stack([
            parts::card("Dokąd".into(), None)
                .child(lines([line(self.folders.here().clone(), format!("Potrzeba około {}, wolne jest 12,4 TB. Zmieści się.", l.bytes(WHOLE)), Button::new("Zmień miejsce").sends(CarryMsg::Where))]))
                .child(parts::note(Tone::Warn, "Pliki nie będą zaszyfrowane".into(), "Kto ma ten dysk, może je przeczytać, dlatego dobrze go pilnuj.".into(), None)),
            parts::split(true, parts::card("Co zabieramy".into(), None).child(takes), parts::card("Czego nie zabieramy".into(), None).child(stays)),
            parts::line([boxed("tv-space"), Button::new("Anuluj").weight(Weight::Quiet).sends(CarryMsg::Main), Button::new("Zabierz dane").weight(Weight::Main).busy(self.busy).sends(CarryMsg::Take)]),
        ])
    }

    fn goes(&self) -> Node<CarryMsg> {
        let l = &self.locale;
        let done = self.page == Page::Done;
        let (tone, name) = match self.page {
            Page::Paused => (Tone::Plain, "Wstrzymane"),
            Page::Stuck => (Tone::Bad, "Zabieranie danych stanęło"),
            Page::Done => (Tone::Good, "Dane są w katalogu"),
            _ if self.share > 0.9 => (Tone::Accent, "Sprawdzamy zapisane pliki"),
            _ => (Tone::Accent, "Zabieramy dane"),
        };
        let share = if done { 1.0 } else { self.share };
        let left = match self.page {
            Page::Goes => format!("zostało około {} min", ((1.0 - share) * 210.0).ceil()),
            Page::Done => format!("gotowe {}", l.when(self.now - 4 * MINUTE, true)),
            _ => String::new(),
        };
        let stuck = (self.page == Page::Stuck).then(|| parts::note(Tone::Bad, "Na dysku skończyło się miejsce".into(), "Zwolnij trochę miejsca i wznów.".into(), None));
        let missed = done.then(|| {
            parts::fold(
                "Nie udało się zabrać 2 rzeczy".into(),
                "powody są też w opisie plików".into(),
                self.more,
                CarryMsg::More,
                things("Czego brakuje", [
                    Thing::new("one", parts::tile("file", Tone::Warn, ""), "skan-0412.tif", "Serwer nie mógł tego odczytać"),
                    Thing::new("two", parts::tile("file", Tone::Warn, ""), "umowa-2019.pdf", "Jest tylko na innym serwerze, szpital-02"),
                ]),
            )
        });
        let copy = Button::new("Kopiuj ścieżkę").icon("copy").bare().weight(Weight::Quiet).sends(CarryMsg::Path);
        let does: Vec<Node<CarryMsg>> = match self.page {
            Page::Goes => vec![Button::new("Wstrzymaj").icon("pause").sends(CarryMsg::Pause)],
            Page::Done => vec![Button::new("Zabierz jeszcze raz").sends(CarryMsg::Start)],
            _ => vec![Button::new("Zacznij od nowa").weight(Weight::Quiet).sends(CarryMsg::Leave), Button::new("Wznów").icon("play").weight(Weight::Main).sends(CarryMsg::Resume)],
        };
        let path = lines([line(self.folders.here().clone(), match self.page {
            Page::Done => "Zacznij od pliku README.txt, jest w nim opis wszystkich plików.",
            Page::Goes => "Możesz zamknąć tę stronę. Praca trwa na serwerze, także po jego ponownym uruchomieniu.",
            _ => "To, co zapisane, zostaje. Po wznowieniu ruszymy od tego samego miejsca.",
        }, parts::line(std::iter::once(copy).chain(does)))]);
        // Whole parts are taken one after another, the biggest last.
        let mut order: Vec<usize> = (0..DATA.len()).collect();
        order.sort_by(|a, b| DATA[*a].3.total_cmp(&DATA[*b].3));
        let mut before = 0.0;
        let mut taken = [0.0; DATA.len()];
        for at in order {
            taken[at] = ((share * WHOLE - before) / DATA[at].3).clamp(0.0, 1.0);
            before += DATA[at].3;
        }
        let inside = things("Co już jest w katalogu", DATA.iter().enumerate().map(|(at, (name, _, glyph, size))| {
            let state = match taken[at] {
                part if part >= 1.0 => parts::state(Tone::Good, "gotowe".into()),
                part if part > 0.0 => parts::state(tone, format!("{:.0}%", part * 100.0).into()),
                _ => parts::state(Tone::Plain, "czeka".into()),
            };
            Thing::new(*name, parts::tile(glyph, Carry::picture(at), ""), *name, if taken[at] > 0.0 && taken[at] < 1.0 { format!("{} z {}", l.bytes(size * taken[at]), l.bytes(*size)) } else { l.bytes(*size) }).state(state)
        }));
        parts::stack([
            parts::framed([busy::steps(l, ["Sprawdzenie", "Zabieranie", "Kontrola plików"].map(Str::from), if done { 3 } else if share > 0.9 { 2 } else { 1 }, |_| None)])
                .maybe(stuck)
                .child(Doing::new(format!("{name}: {} z {}", l.bytes(WHOLE * share), l.bytes(WHOLE)), Some(share)).tone(tone).says(left).node())
                .child(path),
            parts::card("Co już jest w katalogu".into(), None).child(inside).maybe(missed),
        ])
    }

    fn window(&self) -> Option<Node<CarryMsg>> {
        let l = &self.locale;
        let cancel = || Button::new("Anuluj").weight(Weight::Quiet).sends(CarryMsg::Close);
        Some(match self.open {
            Open::Nothing => return None,
            Open::Write => {
                let any = SETTINGS.iter().any(|(id, ..)| on(&self.what, id));
                Window::new("write", "Zapisz ustawienia do pliku")
                    .icon("download")
                    .child(self.what.lines(None).map(CarryMsg::What))
                    .child(text("tv-hint", "Haseł i kluczy w pliku nie będzie. Po wczytaniu program powie, które trzeba wpisać."))
                    .foot([cancel(), Button::new("Zapisz plik").weight(Weight::Main).off(!any).sends(CarryMsg::Written)])
                    .node(l, CarryMsg::Close)
            }
            Open::Read => Window::new("read", "Wczytaj ustawienia z pliku")
                .icon("upload")
                .size(Size::Small)
                .child(self.files.view().map(CarryMsg::Files))
                .child(text("tv-hint", "Plik zapisany w TentaFlow w tym samym miejscu. Zanim cokolwiek się zmieni, zobaczysz podgląd."))
                .foot([cancel(), Button::new("Pokaż zmiany").weight(Weight::Main).busy(self.busy).off(self.files.is_empty() && !self.busy).sends(CarryMsg::Seen)])
                .node(l, CarryMsg::Close),
            Open::Sure => Window::new("sure", "Wczytać na serwer produkcyjny?")
                .icon("upload")
                .size(Size::Small)
                .child(text("", "Na tym serwerze zmieni się lub przybędzie 7 rzeczy. Zaczną działać od razu."))
                .child(self.word.view(None).map(CarryMsg::Word))
                .foot([cancel(), Button::new("Wczytaj").weight(Weight::Main).busy(self.busy).sends(CarryMsg::Sure)])
                .enter(CarryMsg::Sure)
                .node(l, CarryMsg::Close),
            Open::Where => Window::new("where", "Gdzie zapisać dane?").icon("folder").child(self.folders.view(CarryMsg::Folders)).foot([cancel(), Button::new("Wybierz").weight(Weight::Main).sends(CarryMsg::Close)]).node(l, CarryMsg::Close),
            Open::Leave => question(l, "Zacząć od nowa?", format!("W katalogu jest już {}. Nowe zabieranie zacznie się od początku, a tamtego nie da się dokończyć. Zapisane pliki zostaną, usuń je samodzielnie.", l.bytes(WHOLE * self.share)), "Zacznij od nowa", true, CarryMsg::Left, CarryMsg::Close),
        })
    }
}

impl Part for Carry {
    fn state(&self) -> (Tone, Str) {
        match self.page {
            Page::Goes => (Tone::Accent, format!("zabieranie danych {:.0}%", self.share * 100.0).into()),
            Page::Paused => (Tone::Warn, "zabieranie danych wstrzymane".into()),
            Page::Stuck => (Tone::Bad, "zabieranie danych stanęło".into()),
            _ => (Tone::Plain, "plik z ustawieniami, dane".into()),
        }
    }

    fn deeper(&self) -> Option<Str> {
        Some(match self.page {
            Page::Main => return None,
            Page::Preview => "Co się zmieni po wczytaniu".into(),
            Page::Loaded => "Wczytane ustawienia".into(),
            _ => "Zabierz dane".into(),
        })
    }

    fn up(&mut self) {
        (self.page, self.open) = (Page::Main, Open::Nothing);
    }

    fn also(&self) -> &'static [&'static str] {
        &["Eksport ustawień do pliku", "Import ustawień z pliku", "Zabierz dane"]
    }
}

impl Control for Carry {
    type Msg = CarryMsg;

    fn view(&self) -> Node<CarryMsg> {
        let (key, body) = match self.page {
            Page::Main => ("main", self.main()),
            Page::Preview => ("preview", self.preview()),
            Page::Loaded => ("loaded", self.loaded()),
            Page::Start => ("start", self.start()),
            _ => ("goes", self.goes()),
        };
        boxed("").child(body.key(key)).maybe(self.window())
    }

    fn update(&mut self, message: CarryMsg, cx: &mut Cx<CarryMsg>) {
        match message {
            CarryMsg::Main => (self.page, self.open) = (Page::Main, Open::Nothing),
            CarryMsg::Write => self.open = Open::Write,
            CarryMsg::What(message) => cx.inside(CarryMsg::What, |cx| self.what.update(message, cx)),
            CarryMsg::Written => {
                self.open = Open::Nothing;
                cx.say(Say::good("Plik zapisany").says(format!("{HERE}-2026-12-25.tfconfig")));
            }
            CarryMsg::Read => self.open = Open::Read,
            CarryMsg::Files(message) => cx.inside(CarryMsg::Files, |cx| self.files.update(message, cx)),
            CarryMsg::Seen => (self.page, self.open) = (Page::Preview, Open::Nothing),
            CarryMsg::Grid(message) => drop(self.grid.update(message, cx, CarryMsg::Grid)),
            CarryMsg::Load => {
                self.open = Open::Sure;
                cx.focus(self.word.key("word"));
            }
            CarryMsg::Word(message) => cx.inside(CarryMsg::Word, |cx| self.word.update(message, cx)),
            CarryMsg::Sure => {
                let Some(values) = self.word.read(None, cx) else { return };
                if values[0].1.text() != Some("PROD") {
                    return self.word.refuse("word", "Wpisz dokładnie: PROD".into());
                }
                self.busy = true;
                cx.after(ANSWER_MS, CarryMsg::Loaded);
            }
            CarryMsg::Loaded => (self.busy, self.open, self.page) = (false, Open::Nothing, Page::Loaded),
            CarryMsg::Start => self.page = Page::Start,
            CarryMsg::Where => self.open = Open::Where,
            CarryMsg::Folders(message) => drop(self.folders.update(message, cx, CarryMsg::Folders)),
            CarryMsg::Take => {
                (self.page, self.share) = (Page::Goes, 0.0);
                cx.after(ANSWER_MS / 2, CarryMsg::Step);
            }
            CarryMsg::Step if self.page == Page::Goes => {
                self.share += 0.04;
                if self.share >= 1.0 {
                    self.page = Page::Done;
                } else {
                    cx.after(ANSWER_MS / 2, CarryMsg::Step);
                }
            }
            CarryMsg::Step => {}
            CarryMsg::Pause => self.page = Page::Paused,
            CarryMsg::Resume => {
                self.page = Page::Goes;
                cx.after(ANSWER_MS / 2, CarryMsg::Step);
            }
            CarryMsg::Leave => self.open = Open::Leave,
            CarryMsg::Left => (self.page, self.open) = (Page::Start, Open::Nothing),
            CarryMsg::Path => {
                cx.effects.push(Effect::Copy(self.folders.here().to_string()));
                cx.say(Say::good("Skopiowano ścieżkę"));
            }
            CarryMsg::More => self.more = !self.more,
            CarryMsg::Close => self.open = Open::Nothing,
        }
    }
}
