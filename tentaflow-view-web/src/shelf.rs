// =============================================================================
// File: tentaflow-view-web/src/shelf.rs
// Purpose: The controls of the catalogue shown on one page: buttons and marks,
//          fields, windows, a wizard, rights. Also an example of a screen: it is
//          only put together from controls and has no looks of its own.
// =============================================================================

use std::rc::Rc;

use tentaflow_view::data::{Choice, Field, FieldKind, Id, Memory, Right, Tone, Value};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::grid::{self, Column, Grid, Look, Options, Role, View};
use tentaflow_view::node::{boxed, text};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::windows::{question, Size, Window};
use tentaflow_view::wizard::{Step, Wizard, WizardMsg};
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Str};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Buttons,
    Fields,
    Windows,
    Steps,
    Rights,
}

impl Page {
    pub fn named(name: &str) -> Option<Page> {
        Some(match name {
            "buttons" => Page::Buttons,
            "fields" => Page::Fields,
            "windows" => Page::Windows,
            "steps" => Page::Steps,
            "rights" => Page::Rights,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown {
    Question,
    Remove,
    Edit,
    Table,
    Side,
}

#[derive(Clone, Debug)]
pub enum ShelfMsg {
    Say(Str),
    Switch(usize),
    Fill(FormMsg),
    Wrong(FormMsg),
    Save,
    Clear,
    Open(Shown),
    Close,
    Windowed(FormMsg),
    SaveWindow,
    Table(grid::Msg),
    Wizard(WizardMsg),
    NewWizard,
    OnPage(WizardMsg),
    Has(grid::Msg),
    Level(grid::Msg),
}

pub struct Shelf {
    page: Page,
    locale: Locale,
    at: usize,
    form: Form,
    saved: Option<bool>,
    wrong: Form,
    open: Option<Shown>,
    windowed: Form,
    table: Nested<Grid>,
    wizard: Option<Nested<Wizard>>,
    on_page: Nested<Wizard>,
    has: Nested<Grid>,
    level: Nested<Grid>,
}

fn all_fields() -> Rc<[Field]> {
    let sources = [
        Choice::new("base", "Baza danych", Tone::Plain).icon("database").about("PostgreSQL, Oracle, SQL Server"),
        Choice::new("hospital", "System szpitalny", Tone::Plain).icon("network").about("FHIR albo HL7"),
        Choice::new("files", "Folder z plikami", Tone::Plain).icon("folder").about("CSV, Parquet, JSON"),
        Choice::new("bus", "Temat TentaBus", Tone::Plain).icon("bus").about("Zdarzenia na bieżąco").off("Włączy administrator"),
    ];
    let urgent = [Choice::new("no", "Zwykłe", Tone::Info), Choice::new("soon", "Pilne", Tone::Warn), Choice::new("now", "Natychmiast", Tone::Bad)];
    let wards = ["Anestezjologia", "Chirurgia ogólna", "Diagnostyka obrazowa", "Endokrynologia", "Kardiologia", "Laboratorium", "Neurologia", "Onkologia", "Ortopedia", "Pediatria", "Rehabilitacja", "Szpitalny oddział ratunkowy"];
    let wards: Vec<Choice> = wards.iter().enumerate().map(|(at, name)| Choice::new(&at.to_string(), name, Tone::Plain)).collect();
    let states = [
        Choice::new("on", "działa", Tone::Good),
        Choice::new("read", "tylko odczyt", Tone::Info),
        Choice::new("slow", "działa wolno", Tone::Warn),
        Choice::new("off", "wyłączone na stałe", Tone::Bad),
        Choice::new("test", "próbne", Tone::Plain),
    ];
    vec![
        Field::new("source", "Skąd biorą się dane", FieldKind::Choice(sources.to_vec().into())).required(),
        Field::new("name", "Nazwa", FieldKind::Text).required().hint("na przykład Badania TK").about("Widzą ją wszyscy, którzy mają dostęp."),
        Field::new("password", "Hasło", FieldKind::Secret).about("Trafia do sejfu, nikt go już nie zobaczy."),
        Field::new("ward", "Oddział", FieldKind::Choice(wards.into())).required(),
        Field::new("urgent", "Pilność", FieldKind::Choice(urgent.to_vec().into())),
        Field::new("state", "Stan", FieldKind::Choice(states.to_vec().into())),
        Field::new("when", "Początek", FieldKind::Time { clock: true }),
        Field::new("day", "Ważne do", FieldKind::Time { clock: false }),
        Field::new("port", "Port", FieldKind::Number { decimals: 0, unit: "".into() }).range(1.0, 65_535.0),
        Field::new("tries", "Ile razy próbować", FieldKind::Number { decimals: 0, unit: "raz|razy|razy".into() }).range(0.0, 10.0),
        Field::new("limit", "Limit miejsca", FieldKind::Bytes),
        Field::new("length", "Najdłużej", FieldKind::Length),
        Field::new("right", "Prawo grupy Lekarze", FieldKind::Right(Right::Level)),
        Field::new("tags", "Etykiety", FieldKind::Tags).hint("dodaj etykietę"),
        Field::new("note", "Uwagi", FieldKind::Long).hint("Co powinien wiedzieć następny dyżur"),
        Field::new("mail", "Powiadamiaj mnie", FieldKind::Bool).about("Wiadomość, gdy źródło przestanie odpowiadać."),
        Field::new("open", "Widoczne dla wszystkich", FieldKind::Bool),
    ]
    .into()
}

fn filled(form: Form, now: i64) -> Form {
    form.with("source", Value::Text("base".into()))
        .with("name", Value::Text("Badania TK".into()))
        .with("ward", Value::Text("7".into()))
        .with("urgent", Value::Text("soon".into()))
        .with("state", Value::Text("on".into()))
        .with("when", Value::Time(now))
        .with("tries", Value::Number(3.0))
        .with("port", Value::Number(5432.0))
        .with("limit", Value::Number(2.0e12))
        .with("length", Value::Number(90_000.0))
        .with("right", Value::Inherited { value: Rc::new(Value::Text("read".into())), from: "Wszyscy".into() })
        .with("tags", Value::Many(vec![Str::from("tomograf"), Str::from("onkologia")].into()))
        .with("mail", Value::Bool(true))
}

fn names(list: &[&str]) -> Vec<Str> {
    list.iter().map(|name| Str::from(*name)).collect()
}

fn source_steps() -> Vec<Step> {
    vec![
        Step::new("Źródło", "Co podłączasz?", &["source"]).about("Rodzaju nie da się później zmienić."),
        Step::new("Adres", "Gdzie to jest?", &["address", "base", "port", "password"]).about("Hasło trafia do sejfu, nie zapisujemy go tutaj."),
        Step::new("Dostęp", "Kto może używać?", &["who", "read"]),
        Step::new("Sprawdź", "Sprawdź i utwórz", &[]).about("Nic nie zostało jeszcze zapisane."),
    ]
}

fn source_fields() -> Memory {
    let kinds = match &all_fields()[0].kind {
        FieldKind::Choice(kinds) => kinds.clone(),
        _ => Rc::from(Vec::new()),
    };
    let who = [Choice::new("data", "Zespół danych", Tone::Plain).icon("users"), Choice::new("doctors", "Lekarze", Tone::Plain).icon("users"), Choice::new("me", "Tylko ja", Tone::Plain).icon("user")];
    Memory::new(vec![
        Field::new("source", "Rodzaj", FieldKind::Choice(kinds)).required(),
        Field::new("address", "Adres", FieldKind::Text).required().hint("serwer-lab.example"),
        Field::new("base", "Baza", FieldKind::Text).required().short(),
        Field::new("port", "Port", FieldKind::Number { decimals: 0, unit: "".into() }).range(1.0, 65_535.0),
        Field::new("password", "Hasło", FieldKind::Secret),
        Field::new("who", "Dostęp", FieldKind::Choice(who.to_vec().into())).required(),
        Field::new("read", "Tylko odczyt", FieldKind::Bool).about("Nikt nie zmieni danych w tym źródle."),
    ])
}

fn source_wizard(locale: &Locale) -> Wizard {
    Wizard::new(Rc::new(source_fields()), "Nowe źródło danych", "Utwórz", source_steps(), locale.clone())
        .icon("database")
        .with("source", Value::Text("base".into()))
        .with("port", Value::Number(5432.0))
        .with("read", Value::Bool(true))
}

/// Who may do what: the name, what is under it, and one column for every right.
fn people(columns: &[(&str, &str)], kind: Right) -> Memory {
    let icons = [Choice::new("all", "", Tone::Data(5)).icon("globe"), Choice::new("group", "", Tone::Data(1)).icon("users"), Choice::new("person", "", Tone::Data(4)).icon("user"), Choice::new("key", "", Tone::Data(3)).icon("key")];
    let mut fields = vec![
        Field::new("who", "Kto", FieldKind::Text).fixed(),
        Field::new("about", "", FieldKind::Text).fixed(),
        Field::new("icon", "", FieldKind::Choice(icons.to_vec().into())).fixed(),
    ];
    fields.extend(columns.iter().map(|(id, label)| Field::new(id, label, FieldKind::Right(kind))));
    Memory::new(fields).tree()
}

fn person(memory: &mut Memory, part: &Id, name: &str, about: &str, icon: &str, rights: &[&str], above: &[&str]) {
    let id = Id::Text(name.into());
    let mut values = vec![Value::Text(name.into()), Value::Text(about.into()), Value::Text(icon.into())];
    values.extend(rights.iter().map(|right| if right.is_empty() { Value::Missing } else { Value::Text((*right).into()) }));
    memory.push_under(part, id.clone(), values);
    let above: Vec<Id> = above.iter().map(|name| Id::Text((*name).into())).collect();
    memory.inherits(&id, &above);
}

fn part(memory: &mut Memory, name: &str, many: usize) -> Id {
    let id = Id::Text(format!("part {name}").into());
    let mut values = vec![Value::Text(name.into())];
    values.resize(3 + many, Value::Missing);
    memory.push(id.clone(), values);
    id
}

fn rights_grid(memory: Memory, columns: &[(&str, &str)], wide: f64, label: &str, locale: &Locale) -> Grid {
    let mut shown = vec![Column::new("who", 220.0).grow(1.6).look(Look::Over { note: "about".into() }).role(Role::Title)];
    shown.extend(columns.iter().map(|(id, _)| Column::new(id, wide).grow(1.0)));
    let options = Options {
        label: label.to_owned().into(),
        on_phone: Some(View::List),
        edit: true,
        bare: true,
        press_edits: true,
        sections: true,
        icon: Some("icon".into()),
        ..Options::default()
    };
    Grid::new(Rc::new(memory), shown, options, locale.clone())
}

fn has_grid(locale: &Locale) -> Grid {
    let columns = [("see", "Widzi"), ("add", "Dodaje"), ("edit", "Zmienia"), ("share", "Udostępnia"), ("remove", "Usuwa"), ("manage", "Zarządza")];
    let mut memory = people(&columns, Right::Has);
    let groups = part(&mut memory, "Grupy", columns.len());
    person(&mut memory, &groups, "Wszyscy", "domyślnie dla każdego", "all", &["allow", "deny", "deny", "deny", "deny", "deny"], &[]);
    person(&mut memory, &groups, "Lekarze", "64 osoby", "group", &["", "allow", "allow", "", "", ""], &["Wszyscy"]);
    person(&mut memory, &groups, "Radiologia", "12 osób", "group", &["", "", "", "allow", "deny", ""], &["Wszyscy"]);
    let single = part(&mut memory, "Osoby", columns.len());
    person(&mut memory, &single, "Marek Nowak", "Lekarze, Radiologia", "person", &["", "", "", "", "", "allow"], &["Lekarze", "Radiologia", "Wszyscy"]);
    person(&mut memory, &single, "Administrator", "zawsze ma wszystko", "person", &["allow"; 6], &[]);
    memory.fix(&Id::Text("Administrator".into()));
    rights_grid(memory, &columns, 104.0, "Prawa do bloku", locale)
}

fn level_grid(locale: &Locale) -> Grid {
    let columns = [("onk", "Onkologia"), ("lab", "Laboratorium"), ("adm", "Administracja"), ("rob", "Robocze")];
    let mut memory = people(&columns, Right::Level);
    let groups = part(&mut memory, "Grupy", columns.len());
    person(&mut memory, &groups, "Zespół danych", "6 osób", "group", &["delete", "write", "read", "delete"], &[]);
    person(&mut memory, &groups, "Lekarze", "64 osoby", "group", &["read", "read", "none", ""], &["Zespół danych"]);
    let single = part(&mut memory, "Osoby i programy", columns.len());
    person(&mut memory, &single, "Marek Nowak", "Lekarze", "person", &["write", "", "", ""], &["Lekarze"]);
    person(&mut memory, &single, "Import z PACS", "klucz programu", "key", &["write", "none", "none", "none"], &[]);
    rights_grid(memory, &columns, 124.0, "Prawa do zbiorów", locale)
}

impl Shelf {
    /// `table` is shown in the wide window.
    pub fn new(page: Page, table: Grid, locale: Locale, now: i64) -> Shelf {
        let mut wrong = Form::new("wrong", all_fields(), locale.clone()).with("name", Value::Text("".into())).with("port", Value::Number(99_000.0));
        wrong.refuse("name", "To pole musi być wypełnione".into());
        wrong.refuse("port", "Dozwolone od 1 do 65 535".into());
        Shelf {
            page,
            at: 1,
            form: filled(Form::new("form", all_fields(), locale.clone()), now),
            saved: None,
            wrong,
            open: None,
            windowed: filled(Form::new("windowed", all_fields(), locale.clone()), now),
            table: Nested::new("table", table),
            wizard: None,
            on_page: Nested::new("page", source_wizard(&locale).on_page().at_step(1)),
            has: Nested::new("has", has_grid(&locale)),
            level: Nested::new("level", level_grid(&locale)),
            locale,
        }
    }

    fn buttons(&self) -> Node<ShelfMsg> {
        let say = |says: &str| ShelfMsg::Say(says.to_owned().into());
        let row = |small: bool| {
            let size = |button: Button| if small { button.small() } else { button };
            parts::line([
                size(Button::new("Zapisz").icon("save").weight(Weight::Main)).sends(say("Zapisz")),
                size(Button::new("Eksportuj").icon("download")).sends(say("Eksportuj")),
                size(Button::new("Anuluj").weight(Weight::Quiet)).sends(say("Anuluj")),
                size(Button::new("Usuń").icon("trash").weight(Weight::Danger)).sends(say("Usuń")),
                size(Button::new("Usuń na stałe").weight(Weight::Final)).sends(say("Usuń na stałe")),
            ])
        };
        let states = parts::line([
            Button::new("Zapisuję").weight(Weight::Main).busy(true).sends(say("")),
            Button::new("Czeka").busy(true).sends(say("")),
            Button::new("Niedostępny").off(true).sends(say("")),
            Button::new("Włączony").icon("filter").on(true).sends(say("Włączony")),
            Button::new("Dalej").after("chevron-right").sends(say("Dalej")),
            Button::new("Więcej").after("chevron-down").sends(say("Więcej")),
        ]);
        let bare = parts::line(["edit", "copy", "share", "refresh", "trash", "more"].map(|glyph| Button::new(glyph).icon(glyph).bare().weight(Weight::Quiet).sends(say(glyph))));
        let framed = parts::line(["plus", "search", "sliders", "calendar"].map(|glyph| Button::new(glyph).icon(glyph).bare().sends(say(glyph))));
        let views = parts::switcher("Widok".into(), ["Dzień", "Tydzień", "Miesiąc"].into_iter().enumerate().map(|(at, name)| (None, name.into(), at == self.at, ShelfMsg::Switch(at))));
        let marks = parts::line([
            parts::state(Tone::Good, "działa".into()),
            parts::state(Tone::Info, "w toku".into()),
            parts::state(Tone::Warn, "wymaga uwagi".into()),
            parts::state(Tone::Bad, "błąd".into()),
            parts::state(Tone::Plain, "wyłączone".into()),
        ]);
        let kinds = parts::line((1..=5).map(|at| parts::mark(Tone::Data(at), ["TK", "MR", "RTG", "USG", "PET"][usize::from(at) - 1].into())));
        let tags = parts::line([(Tone::Accent, "nowe"), (Tone::Good, "przyjęte"), (Tone::Warn, "próbne"), (Tone::Bad, "wstrzymane"), (Tone::Plain, "kopia")].map(|(tone, says)| parts::tag(tone, says.into())));
        let faces = parts::line(["Anna Kowalska", "Marek Nowak", "Ewa Wiśniewska", "Paweł Zieliński"].map(parts::face));
        let again = Button::new("Spróbuj ponownie").small().sends(say("Spróbuj ponownie"));
        let done = |share: f64, tone: Tone, says: &str| parts::stack([text("tv-window__says", says.to_owned()), parts::progress(share, tone, says.to_owned().into())]);
        parts::beside(420, [
            parts::stack([
                parts::card("Przyciski".into(), None).child(row(false)).child(row(true)).child(states),
                parts::card("Same znaki".into(), None).child(bare).child(framed).child(parts::line([views])),
            ]),
            parts::stack([
                parts::card("Stan i rodzaj".into(), None).child(marks).child(kinds).child(tags).child(faces),
                parts::card("Postęp".into(), None).child(done(0.62, Tone::Accent, "Dopisywanie wierszy")).child(done(0.94, Tone::Warn, "Miejsce na dysku")).child(done(1.0, Tone::Good, "Kopia")),
            ]),
            parts::stack([
            parts::card("Wiadomości na ekranie".into(), None)
                .child(parts::note(Tone::Info, "Od jutra nowa wersja".into(), "Program będzie niedostępny od 22:00 do 22:15.".into(), None))
                .child(parts::note(Tone::Good, "Połączenie działa".into(), "Odpowiedź po 38 ms.".into(), None))
                .child(parts::note(Tone::Warn, "Kończy się miejsce".into(), "Zostało 6% na dysku z obrazami.".into(), None))
                .child(parts::note(Tone::Bad, "Laboratorium nie odpowiada".into(), "Ostatnia próba o 14:02.".into(), Some(again))),
            parts::card("Pusto".into(), None).child(parts::nothing("table", "Nie ma jeszcze żadnej tabeli".into(), "Pierwszą zrobisz z pliku albo z bazy.".into(), Some(Button::new("Nowa tabela").icon("plus").weight(Weight::Main).sends(say("Nowa tabela"))))),
            ]),
        ])
    }

    fn fields(&self) -> Node<ShelfMsg> {
        let first = names(&["source", "name", "password", "ward", "urgent", "state", "right"]);
        let second = names(&["when", "day", "port", "tries", "limit", "length", "tags", "note", "mail", "open"]);
        let foot = |form: &Shelf| {
            parts::line([
                match form.saved {
                    Some(true) => parts::state(Tone::Good, "Zapisane".into()),
                    Some(false) => parts::state(Tone::Bad, "Popraw zaznaczone pola".into()),
                    None => boxed("tv-space"),
                },
                Button::new("Wyczyść").weight(Weight::Quiet).sends(ShelfMsg::Clear),
                Button::new("Zapisz").weight(Weight::Main).sends(ShelfMsg::Save),
            ])
        };
        parts::beside(440, [
            parts::card("Wybór i tekst".into(), None).child(self.form.view(Some(&first)).map(ShelfMsg::Fill)),
            parts::stack([
                parts::card("Liczby, daty i reszta".into(), None).child(self.form.view(Some(&second)).map(ShelfMsg::Fill)).child(foot(self)),
                parts::card("Kiedy coś jest źle".into(), None).child(self.wrong.view(Some(&names(&["name", "port"]))).map(ShelfMsg::Wrong)),
            ]),
        ])
    }

    fn windows(&self) -> Node<ShelfMsg> {
        let open = |says: &str, glyph: &'static str, shown: Shown| Button::new(says.to_owned()).icon(glyph).sends(ShelfMsg::Open(shown));
        parts::beside(420, [
            parts::card("Pytania".into(), None).child(text("tv-window__says", "Małe okno. Przycisk mówi, co się stanie.")).child(parts::line([open("Zwykłe pytanie", "question", Shown::Question), open("Usunięcie", "trash", Shown::Remove)])),
            parts::card("Okna".into(), None).child(text("tv-window__says", "W środku są te same pola i ten sam grid co na ekranie.")).child(parts::line([open("Formularz", "edit", Shown::Edit), open("Szerokie z tabelą", "table", Shown::Table), open("Z boku ekranu", "panel-right", Shown::Side)])),
        ])
    }

    fn window(&self, shown: Shown) -> Node<ShelfMsg> {
        let l = &self.locale;
        let cancel = || Button::new("Anuluj").weight(Weight::Quiet).sends(ShelfMsg::Close);
        match shown {
            Shown::Question => question(l, "Wysłać raport teraz?", "Dostanie go 14 osób z listy „Kierownicy oddziałów”.", "Wyślij", false, ShelfMsg::Say("Wyślij".into()), ShelfMsg::Close),
            Shown::Remove => question(l, "Usunąć „badania-tk-2024”?", "Zniknie 41 200 plików, razem 7,1 TB. Tego nie da się cofnąć.", "Usuń 41 200 plików", true, ShelfMsg::Say("Usuń".into()), ShelfMsg::Close),
            Shown::Edit => Window::new("edit", "Zmień źródło")
                .icon("database")
                .child(self.windowed.view(Some(&names(&["name", "ward", "when", "limit", "urgent", "mail"]))).map(ShelfMsg::Windowed))
                .foot([cancel(), Button::new("Zapisz").weight(Weight::Main).sends(ShelfMsg::SaveWindow)])
                .keeps(self.windowed.touched())
                .enter(ShelfMsg::SaveWindow)
                .node(l, ShelfMsg::Close),
            Shown::Table => Window::new("table", "Wybierz bucket").icon("package").size(Size::Wide).child(self.table.view(ShelfMsg::Table)).foot([cancel(), Button::new("Wybierz").weight(Weight::Main).sends(ShelfMsg::Close)]).node(l, ShelfMsg::Close),
            Shown::Side => Window::new("side", "Szczegóły źródła")
                .icon("info")
                .size(Size::Side)
                .child(parts::note(Tone::Good, "Działa".into(), "Ostatnie zapytanie 2 minuty temu.".into(), None))
                .child(self.windowed.summary(None).map(ShelfMsg::Windowed))
                .foot([Button::new("Zmień").icon("edit").sends(ShelfMsg::Open(Shown::Edit))])
                .node(l, ShelfMsg::Close),
        }
    }

    fn steps(&self) -> Node<ShelfMsg> {
        parts::beside(420, [
            parts::card("Kreator w oknie".into(), None)
                .child(text("tv-window__says", "Do wcześniejszego kroku wraca się naciskając jego numer. Na końcu widać wszystko, co wpisano, i dopiero wtedy coś się zapisuje."))
                .child(parts::line([Button::new("Nowe źródło danych").icon("plus").weight(Weight::Main).sends(ShelfMsg::NewWizard)])),
            parts::card("Ten sam kreator na stronie".into(), None).child(self.on_page.view(ShelfMsg::OnPage)),
        ])
    }

    fn rights(&self) -> Node<ShelfMsg> {
        parts::stack([
            parts::card("Ma, nie ma, dziedziczy".into(), None).child(self.has.view(ShelfMsg::Has)),
            parts::card("Odczyt, zapis, usuwanie".into(), None).child(self.level.view(ShelfMsg::Level)),
        ])
    }
}

impl Control for Shelf {
    type Msg = ShelfMsg;

    fn view(&self) -> Node<ShelfMsg> {
        parts::stack([match self.page {
            Page::Buttons => self.buttons(),
            Page::Fields => self.fields(),
            Page::Windows => self.windows(),
            Page::Steps => self.steps(),
            Page::Rights => self.rights(),
        }])
        .maybe(self.open.map(|shown| self.window(shown)))
        .maybe(self.wizard.as_ref().map(|wizard| wizard.view(ShelfMsg::Wizard)))
    }

    fn update(&mut self, message: ShelfMsg, cx: &mut Cx<ShelfMsg>) {
        match message {
            ShelfMsg::Say(says) => {
                self.open = None;
                cx.emit("act", vec![("co".into(), Value::Text(says))]);
            }
            ShelfMsg::Switch(at) => self.at = at,
            ShelfMsg::Fill(message) => {
                self.saved = None;
                cx.inside(ShelfMsg::Fill, |cx| self.form.update(message, cx));
            }
            ShelfMsg::Wrong(message) => cx.inside(ShelfMsg::Wrong, |cx| self.wrong.update(message, cx)),
            ShelfMsg::Save => self.saved = Some(self.form.read(None, cx).is_some()),
            ShelfMsg::Clear => {
                self.saved = None;
                self.form = Form::new("form", all_fields(), self.locale.clone());
            }
            ShelfMsg::Open(shown) => self.open = Some(shown),
            ShelfMsg::Close => self.open = None,
            ShelfMsg::Windowed(message) => cx.inside(ShelfMsg::Windowed, |cx| self.windowed.update(message, cx)),
            ShelfMsg::SaveWindow => {
                if self.windowed.read(None, cx).is_some() {
                    self.open = None;
                }
            }
            ShelfMsg::Table(message) => {
                self.table.update(message, cx, ShelfMsg::Table);
            }
            ShelfMsg::NewWizard => self.wizard = Some(Nested::new("new", source_wizard(&self.locale))),
            ShelfMsg::Wizard(message) => {
                let Some(wizard) = &mut self.wizard else { return };
                let told = wizard.update(message, cx, ShelfMsg::Wizard);
                if wizard.control.is_over() {
                    self.wizard = None;
                }
                if told.iter().any(|(name, _)| *name == "done") {
                    cx.emit("act", vec![("co".into(), Value::Text("Utworzono źródło danych".into()))]);
                }
            }
            ShelfMsg::OnPage(message) => {
                self.on_page.update(message, cx, ShelfMsg::OnPage);
                if self.on_page.control.is_over() {
                    self.on_page = Nested::new("page", source_wizard(&self.locale).on_page());
                }
            }
            ShelfMsg::Has(message) => {
                self.has.update(message, cx, ShelfMsg::Has);
            }
            ShelfMsg::Level(message) => {
                self.level.update(message, cx, ShelfMsg::Level);
            }
        }
    }
}
