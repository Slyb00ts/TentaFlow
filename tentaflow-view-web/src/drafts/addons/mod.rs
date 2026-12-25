// =============================================================================
// File: tentaflow-view-web/src/drafts/addons/mod.rs
// Purpose: The addons of the hospital: which there are, what is wrong with them,
//          and what an administrator does with one of them.
// =============================================================================

mod add;
mod one;

use tentaflow_view::data::{Field, FieldKind, Tone, Value};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::frame::Family;
use tentaflow_view::head::{page, Head};
use tentaflow_view::node::{boxed, text};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::toasts::{Toasts, ToastsMsg};
use tentaflow_view::windows::{question, Window};
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Say, Str};

use add::{Add, AddMsg};
use one::{One, OneMsg};

/// What an addon is made for decides what there is to set in it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Sort {
    /// People sign in to another company with it.
    Suite,
    Cameras,
    Plain,
}

#[derive(Clone, Debug)]
struct Addon {
    name: Str,
    icon: &'static str,
    tone: Tone,
    about: &'static str,
    sort: Sort,
    version: &'static str,
    /// There is a newer one, and what is new in it.
    newer: Option<(&'static str, &'static str)>,
    /// It will not work until somebody does something about it.
    lacks: Option<&'static str>,
    on: bool,
    seen: &'static str,
}

fn plain(name: &str, icon: &'static str, tone: Tone, about: &'static str) -> Addon {
    Addon { name: name.into(), icon, tone, about, sort: Sort::Plain, version: "1.2", newer: None, lacks: None, on: true, seen: "wszyscy" }
}

fn office() -> Addon {
    Addon { sort: Sort::Suite, version: "1.0", ..plain("Microsoft 365", "grid-2x2", Tone::Data(1), "Kalendarz Outlook, poczta, Teams i pliki") }
}

fn google() -> Addon {
    Addon { sort: Sort::Suite, version: "1.0", ..plain("Google", "globe", Tone::Data(5), "Kalendarz, Gmail i Dysk") }
}

fn installed(fresh: bool) -> Vec<Addon> {
        let mut all = vec![
        Addon { newer: Some(("1.5", "Liczenie osób w poczekalni i szybsze wyszukiwanie w nagraniach.")), sort: Sort::Cameras, version: "1.4", seen: "3 grupy", ..plain("TentaVision", "cameras", Tone::Data(4), "Kamery i zdarzenia na obrazie") },
        Addon { lacks: Some("Brakuje adresu serwera"), seen: "administratorzy", ..plain("IBM i", "host", Tone::Data(2), "Dane z systemu IBM i") },
        plain("Dane firm", "building", Tone::Data(3), "Adres, NIP i REGON po nazwie firmy"),
        plain("Deep Research", "search", Tone::Data(5), "Szuka w wielu źródłach i pisze raport"),
        plain("Kontakty", "users", Tone::Data(2), "Osoby i firmy, z którymi pracujecie"),
        Addon { seen: "2 grupy", ..plain("Magazyn danych", "database", Tone::Data(1), "Pliki i obrazy, zgodne z S3") },
        plain("Notatki", "notebook", Tone::Data(3), "Wspólne notatki i dyktowanie"),
        Addon { seen: "1 grupa", ..plain("Rozmowy telefoniczne", "phone", Tone::Data(4), "Odbiera i wykonuje połączenia") },
        plain("Tłumacz", "translate", Tone::Data(5), "Teksty i dokumenty"),
        Addon { on: false, ..plain("Robot Go2", "robot-arm", Tone::Data(2), "Sterowanie robotem i obraz z jego kamer") },
    ];
    if !fresh {
        all.insert(6, office());
    }
    all
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Ask {
    Nothing,
    Off(usize),
    Update(usize),
    Copy(usize),
    Remove(usize),
}

#[derive(Clone, Debug)]
pub enum AddonsMsg {
    Search(Str),
    Open(usize),
    Turn(usize),
    Ask(usize, char),
    Yes,
    No,
    Word(FormMsg),
    Add,
    Adds(AddMsg),
    One(OneMsg),
    Toasts(ToastsMsg),
}

pub struct Addons {
    locale: Locale,
    now: i64,
    state: Str,
    all: Vec<Addon>,
    search: Str,
    one: Option<(usize, Nested<One>)>,
    add: Option<Nested<Add>>,
    ask: Ask,
    /// The name of a copy, or the name typed to be sure.
    word: Form,
    toasts: Toasts<AddonsMsg>,
}

impl Addons {
    /// `state` names an addon to open and its tab: `office,rights`.
    pub fn new(locale: Locale, now: i64, state: &str) -> Addons {
        let has = |word: &str| state.split(',').any(|own| own == word);
        let mut addons = Addons { state: state.into(), all: installed(has("fresh")), search: "".into(), one: None, add: None, ask: Ask::Nothing, word: Form::new("word", Vec::new().into(), locale.clone()), toasts: Toasts::new(locale.clone()), locale, now };
        let wanted = if has("office") { Some(Sort::Suite) } else if has("cameras") { Some(Sort::Cameras) } else { None };
        if let Some(at) = wanted.and_then(|sort| addons.all.iter().position(|one| one.sort == sort)) {
            addons.opens(at);
        }
        addons
    }

    fn opens(&mut self, at: usize) {
        self.one = Some((at, Nested::new("one", One::new(self.all[at].clone(), &self.state, self.now, self.locale.clone()))));
    }

    /// What is on the page of an addon is read again after it changed.
    fn changed(&mut self, at: usize) {
        if let Some((open, one)) = &mut self.one {
            if *open == at {
                one.addon = self.all[at].clone();
            }
        }
    }

    fn line(&self, at: usize) -> Thing<AddonsMsg> {
        let one = &self.all[at];
        let line = Thing::new(one.name.clone(), parts::tile(one.icon, one.tone, ""), one.name.clone(), one.lacks.unwrap_or(one.about)).opens(AddonsMsg::Open(at));
        let press = |says: &str, message| Button::new(says).small().sends(message);
        if one.lacks.is_some() {
            return line.state(parts::state(Tone::Warn, "nie działa".into())).does([press("Uzupełnij", AddonsMsg::Open(at))]);
        }
        if let Some((version, _)) = one.newer {
            return line.state(parts::state(Tone::Info, format!("jest wersja {version}").into())).does([press("Aktualizuj", AddonsMsg::Ask(at, 'u'))]);
        }
        line.state(text("tv-hint", one.seen)).does([parts::toggle(one.on, one.name.clone(), AddonsMsg::Turn(at))])
    }

    fn list(&self) -> Node<AddonsMsg> {
        let sought = self.search.to_lowercase();
        let found: Vec<usize> = (0..self.all.len()).filter(|&at| self.all[at].name.to_lowercase().contains(&sought) || self.all[at].about.to_lowercase().contains(&sought)).collect();
        let part = |title: &str, belongs: &dyn Fn(&Addon) -> bool| {
            let all: Vec<usize> = found.iter().copied().filter(|&at| belongs(&self.all[at])).collect();
            (!all.is_empty()).then(|| parts::card(title.into(), None).child(things(title, all.into_iter().map(|at| self.line(at)))))
        };
        let waits = |one: &Addon| one.lacks.is_some() || one.newer.is_some();
        let cards: Vec<_> = [part("Do zrobienia", &waits), part("Włączone", &|one| one.on && !waits(one)), part("Wyłączone", &|one| !one.on && !waits(one))].into_iter().flatten().collect();
        let search = parts::Field::new("Szukaj dodatku", self.search.clone()).hint("Szukaj").icon("search").node(Some("search"), |typed| AddonsMsg::Search(typed.to_owned().into()), Some(AddonsMsg::Search("".into())));
        let head = Head::new("Addons").icon("puzzle", Family::Data).does([search, Button::new("Dodaj addon").icon("plus").weight(Weight::Main).sends(AddonsMsg::Add)]);
        let none = cards.is_empty().then(|| parts::nothing("search", "Nie ma takiego dodatku".into(), "Może jest w katalogu.".into(), Some(Button::new("Dodaj addon").icon("plus").sends(AddonsMsg::Add))));
        page(head, cards.into_iter().chain(none))
    }

    fn window(&self) -> Option<Node<AddonsMsg>> {
        let l = &self.locale;
        let foot = |does: &str, weight| [Button::new("Anuluj").weight(Weight::Quiet).sends(AddonsMsg::No), Button::new(does).weight(weight).sends(AddonsMsg::Yes)];
        let word = || self.word.view(None).map(AddonsMsg::Word);
        Some(match self.ask {
            Ask::Nothing => return None,
            Ask::Off(at) => {
                let one = &self.all[at];
                let says = if one.sort == Sort::Suite {
                    "142 osoby przestaną widzieć tu kalendarz, pocztę i pliki, a 2 przepływy staną. Konta zostaną połączone."
                } else {
                    "Zniknie z menu i przestanie pracować. Dane i ustawienia zostają."
                };
                question(l, format!("Wyłączyć {}?", one.name), says, "Wyłącz", false, AddonsMsg::Yes, AddonsMsg::No)
            }
            Ask::Update(at) => {
                let one = &self.all[at];
                let (version, says) = one.newer.unwrap_or((one.version, ""));
                let fact = |name: &'static str, says: String| (name.into(), text("", says));
                Window::new("update", format!("Aktualizuj {}", one.name))
                    .icon("download")
                    .child(parts::facts([fact("Wersja", format!("{} → {version}", one.version)), fact("Co nowego", says.into()), fact("W czasie zmiany", "nie działa około minuty".into())]))
                    .child(parts::note(Tone::Warn, "Prosi o nowe prawo".into(), "Zapisywanie zdjęć w Magazynie danych. Aktualizując, zgadzasz się na nie.".into(), None))
                    .foot(foot("Aktualizuj", Weight::Main))
                    .node(l, AddonsMsg::No)
            }
            Ask::Copy(at) => Window::new("copy", format!("Kopia: {}", self.all[at].name))
                .icon("copy")
                .child(word())
                .child(text("tv-hint", "Drugi taki sam dodatek z własnymi ustawieniami i pustymi danymi."))
                .foot(foot("Utwórz", Weight::Main))
                .enter(AddonsMsg::Yes)
                .node(l, AddonsMsg::No),
            Ask::Remove(at) => {
                let one = &self.all[at];
                let line = |key: &'static str, glyph, name: &'static str, says: &'static str, tone, state: &'static str| Thing::new(key, parts::tile(glyph, Tone::Plain, ""), name, says).state(parts::state(tone, state.into()));
                Window::new("remove", format!("Odinstalować {}?", one.name))
                    .child(things("Co się stanie", [
                        line("data", "database", "Dane dodatku", "Baza, pliki i zapisane hasła, 84 MB", Tone::Bad, "usuniemy"),
                        line("people", "link", "Połączone konta", "142 osoby połączą je od nowa, jeśli wróci", Tone::Bad, "usuniemy"),
                        line("log", "audit", "Dziennik", "Wpisy o tym, kto i co robił", Tone::Good, "zostaje"),
                    ]))
                    .child(parts::part("Na serwerach", "", things("Na serwerach", [
                        line("one", "host", "szpital-01", "Ten serwer", Tone::Info, "od razu"),
                        line("two", "host", "szpital-02", "Teraz nie odpowiada", Tone::Warn, "gdy wróci"),
                    ])))
                    .child(word())
                    .foot(foot("Odinstaluj", Weight::Final))
                    .keeps(self.word.touched())
                    .node(l, AddonsMsg::No)
            }
        })
    }

    fn asks(&mut self, ask: Ask) {
        let field = match ask {
            Ask::Copy(_) => Some(Field::new("name", "Nazwa kopii", FieldKind::Text).required().hint("na przykład Microsoft 365, przychodnia")),
            Ask::Remove(at) => Some(Field::new("name", &format!("Wpisz „{}”, żeby potwierdzić", self.all[at].name), FieldKind::Text).required()),
            _ => None,
        };
        self.word = Form::new("word", field.into_iter().collect(), self.locale.clone());
        self.ask = ask;
    }

    fn does(&mut self, cx: &mut Cx<AddonsMsg>) {
        let typed = if self.word.is_open() || matches!(self.ask, Ask::Copy(_) | Ask::Remove(_)) {
            match self.word.read(None, cx).as_deref() {
                Some([(_, Value::Text(name)), ..]) => name.clone(),
                _ => return,
            }
        } else {
            "".into()
        };
        match self.ask {
            Ask::Off(at) => {
                self.all[at].on = false;
                self.changed(at);
                cx.say(Say::good(format!("Wyłączono {}", self.all[at].name)).does("Cofnij", AddonsMsg::Turn(at)));
            }
            Ask::Update(at) => {
                if let Some((version, _)) = self.all[at].newer.take() {
                    self.all[at].version = version;
                }
                self.changed(at);
                cx.say(Say::good(format!("{} ma już wersję {}", self.all[at].name, self.all[at].version)));
            }
            Ask::Copy(at) => {
                self.all.insert(at + 1, Addon { name: typed.clone(), newer: None, seen: "administratorzy", ..self.all[at].clone() });
                self.one = None;
                cx.say(Say::good(format!("Dodano {typed}")).does("Ustaw", AddonsMsg::Open(at + 1)));
            }
            Ask::Remove(at) if typed != self.all[at].name => return self.word.refuse("name", format!("Wpisz dokładnie: {}", self.all[at].name).into()),
            Ask::Remove(at) => {
                let gone = self.all.remove(at);
                self.one = None;
                cx.say(Say::good(format!("Odinstalowano {}", gone.name)));
            }
            Ask::Nothing => {}
        }
        self.ask = Ask::Nothing;
    }
}

impl Control for Addons {
    type Msg = AddonsMsg;

    fn view(&self) -> Node<AddonsMsg> {
        let body = match &self.one {
            Some((_, one)) => one.view(AddonsMsg::One).key("one"),
            None => self.list().key("list"),
        };
        boxed("").child(body).maybe(self.window()).maybe(self.add.as_ref().map(|add| add.view(AddonsMsg::Adds))).child(self.toasts.view(AddonsMsg::Toasts))
    }

    fn update(&mut self, message: AddonsMsg, cx: &mut Cx<AddonsMsg>) {
        match message {
            AddonsMsg::Search(text) => self.search = text,
            AddonsMsg::Open(at) => self.opens(at),
            AddonsMsg::Turn(at) if self.all[at].on => self.asks(Ask::Off(at)),
            AddonsMsg::Turn(at) => {
                self.all[at].on = true;
                self.changed(at);
                cx.say(Say::good(format!("Włączono {}", self.all[at].name)));
            }
            AddonsMsg::Ask(at, what) => self.asks(match what {
                'u' => Ask::Update(at),
                'c' => Ask::Copy(at),
                _ => Ask::Remove(at),
            }),
            AddonsMsg::Yes => self.does(cx),
            AddonsMsg::No => self.ask = Ask::Nothing,
            AddonsMsg::Word(message) => cx.inside(AddonsMsg::Word, |cx| self.word.update(message, cx)),
            AddonsMsg::Add => self.add = Some(Nested::new("add", Add::new(self.all.iter().map(|one| one.name.clone()).collect(), self.locale.clone()))),
            AddonsMsg::Adds(message) => {
                let Some(add) = &mut self.add else { return };
                for (name, _) in add.update(message, cx, AddonsMsg::Adds) {
                    if name == "added" {
                        if let Some(one) = self.add.as_ref().and_then(|add| add.chosen()) {
                            let at = self.all.iter().position(|own| own.name > one.name).unwrap_or(self.all.len());
                            cx.say(Say::good(format!("Dodano {}", one.name)));
                            self.all.insert(at, one);
                            self.opens(at);
                        }
                    }
                    self.add = None;
                    break;
                }
            }
            AddonsMsg::One(message) => {
                let Some((at, one)) = &mut self.one else { return };
                let at = *at;
                for (name, _) in one.update(message, cx, AddonsMsg::One) {
                    match name {
                        "back" => self.one = None,
                        "turn" => self.update(AddonsMsg::Turn(at), cx),
                        "update" => self.asks(Ask::Update(at)),
                        "copy" => self.asks(Ask::Copy(at)),
                        "remove" => self.asks(Ask::Remove(at)),
                        _ => {}
                    }
                }
            }
            AddonsMsg::Toasts(message) => {
                if let Some(message) = self.toasts.update(message, cx, AddonsMsg::Toasts) {
                    self.update(message, cx);
                }
            }
        }
        self.toasts.gather(cx, AddonsMsg::Toasts);
    }
}
