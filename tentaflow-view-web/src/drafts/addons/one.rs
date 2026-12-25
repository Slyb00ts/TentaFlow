// =============================================================================
// File: tentaflow-view-web/src/drafts/addons/one.rs
// Purpose: One addon: how it is set, who may do what in it, whose accounts it
//          works on, what it can do, what it may use and what it did. Today the
//          same is on twelve tabs.
// =============================================================================

use std::rc::Rc;

use tentaflow_view::busy;
use tentaflow_view::data::{Choice, Field, FieldKind, Id, Memory, Right, Tone, Value};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::frame::Family;
use tentaflow_view::grid::{self, Action, Column, Grid, Look, Options, Role, Rows, Select, View};
use tentaflow_view::head::{page, tabs, trail, Head, Tab};
use tentaflow_view::node::{boxed, text, On};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::people::{People, PeopleMsg, Who};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::{menu, question, Size, Window};
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Say, Str};

use super::super::{picked, reach_fields, Reach, DAY, GOOGLE, MICROSOFT, MINUTE, SIGNS_IN_MS};
use super::add::{back_address, registration, whose};
use super::{Addon, Sort};

/// Tools: the name, what it does, and what has to be given to it.
type Tool = (&'static str, &'static str, &'static [(&'static str, &'static str)]);
const OFFICE_TOOLS: [Tool; 8] = [
    ("Pokaż terminy", "Terminy z wybranych kalendarzy", &[("dni", "Ile dni naprzód")]),
    ("Dodaj termin", "Wpisuje termin i zaprasza osoby", &[("tytuł", "Nazwa terminu"), ("początek", "Dzień i godzina"), ("osoby", "Kogo zaprosić, można pominąć")]),
    ("Szukaj w poczcie", "Wiadomości według słów, osoby i daty", &[("czego", "Słowa do znalezienia"), ("od", "Data, można pominąć")]),
    ("Wyślij wiadomość", "Wysyła wiadomość e-mail", &[("do", "Adresy odbiorców"), ("temat", "Temat"), ("treść", "Treść wiadomości")]),
    ("Napisz na Teams", "Wiadomość do osoby albo na kanał", &[("do", "Osoba albo kanał"), ("treść", "Treść wiadomości")]),
    ("Notatki ze spotkania", "Przebieg spotkania z Teams", &[("spotkanie", "Które spotkanie")]),
    ("Szukaj w plikach", "Pliki z OneDrive i SharePoint", &[("czego", "Słowa do znalezienia")]),
    ("Pobierz plik", "Treść pliku do odpowiedzi", &[("plik", "Który plik")]),
];
const CAMERA_TOOLS: [Tool; 3] = [
    ("Zdjęcie z kamery", "Obraz z tej chwili", &[("kamera", "Która kamera")]),
    ("Szukaj w nagraniach", "Osoby i rzeczy według opisu", &[("czego", "Opis, na przykład niebieski wózek"), ("od", "Data, można pominąć")]),
    ("Policz osoby", "Ile osób widzi kamera", &[("kamera", "Która kamera")]),
];

const FLOWS: [&str; 3] = ["Obsługa zdarzenia", "Zgłoszenie do ochrony", "Wezwanie serwisu"];

/// People and groups with rights of their own: the name, what is said under it,
/// the picture, the rights, and from whom come those not set here.
type Holder = (Str, &'static str, &'static str, Vec<&'static str>, &'static [&'static str]);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Open {
    Nothing,
    Menu,
    Data,
    Model(usize),
    Tool(usize),
    Host,
    Vectors,
    Flow,
    Who,
    /// The account of everybody is being signed in.
    Shared,
    Leave,
}

#[derive(Clone, Debug)]
pub enum OneMsg {
    Back,
    Tab(Str),
    /// For the owner: `turn`, `update`, `copy`, `remove`.
    Tell(&'static str),
    Open(char, usize),
    Close,
    Reload,
    Set(FormMsg),
    Limits(FormMsg),
    Asked(FormMsg),
    Save,
    SaveLimits,
    Yes,
    Joined,
    Refuse(usize),
    Request(bool),
    Turn(char),
    Rights(grid::Msg),
    Accounts(grid::Msg),
    Log(grid::Msg),
    People(PeopleMsg),
}

pub struct One {
    pub addon: Addon,
    locale: Locale,
    now: i64,
    tab: Str,
    reach: &'static [Reach],
    tools: &'static [Tool],
    shared: bool,
    /// The one account of everybody is signed in.
    joined: bool,
    set: Form,
    limits: Form,
    /// What the window asks for.
    asked: Form,
    open: Open,
    models: Vec<(&'static str, &'static str, Option<&'static str>, bool)>,
    hosts: Vec<(Str, &'static str, bool)>,
    /// Only the addresses on the list; people may ask for the addon.
    strict: bool,
    asking: bool,
    request: bool,
    outside_vectors: bool,
    /// What starts when somebody sends the form of the addon.
    flow: Str,
    holders: Vec<Holder>,
    rights: Nested<Grid>,
    accounts: Nested<Grid>,
    log: Nested<Grid>,
    who: Nested<People>,
}

fn quiet(says: impl Into<Str>) -> Node<OneMsg> {
    text("tv-hint", says)
}

impl One {
    pub fn new(addon: Addon, state: &str, now: i64, locale: Locale) -> One {
        let has = |word: &str| state.split(',').any(|own| own == word);
        let reach: &[Reach] = match addon.sort {
            Sort::Suite if addon.name.starts_with("Google") => &GOOGLE,
            Sort::Suite => &MICROSOFT,
            _ => &[],
        };
        let set: Vec<Field> = match addon.sort {
            Sort::Suite => reach_fields(reach).collect(),
            Sort::Cameras => vec![
                Field::new("faces", "Twarze na obrazie", FieldKind::Choice([("blur", "Rozmyte"), ("clear", "Widoczne")].map(|(id, name)| Choice::new(id, name, Tone::Plain)).into())).required(),
                Field::new("days", "Nagrania trzymaj przez", FieldKind::Number { decimals: 0, unit: "dni".into() }).range(1.0, 90.0).required(),
                Field::new("sure", "Zgłaszaj, gdy pewność co najmniej", FieldKind::Number { decimals: 0, unit: "%".into() }).range(1.0, 100.0).required(),
                Field::new("key", "Hasło do kamer", FieldKind::Secret).about("Jest zapisane. Wpisz nowe, żeby je zmienić."),
            ],
            Sort::Plain if addon.lacks.is_some() => vec![Field::new("host", "Adres serwera", FieldKind::Text).required().hint("ibmi.szpital.example"), Field::new("user", "Użytkownik", FieldKind::Text).required(), Field::new("key", "Hasło", FieldKind::Secret).required()],
            Sort::Plain => Vec::new(),
        };
        let set = Form::new("set", set.into(), locale.clone())
            .with("faces", Value::Text("blur".into()))
            .with("days", Value::Number(14.0))
            .with("sure", Value::Number(70.0));
        let set = reach.iter().fold(set, |form, (id, _, right)| form.with(id, Value::Text((*right).into())));
        let number = |id, name, unit: &'static str, now: &str| Field::new(id, name, FieldKind::Number { decimals: 0, unit: unit.into() }).about(now).required();
        let limits = vec![
            number("many", "Ile uruchomień naraz", "", "Teraz działa 1.").range(1.0, 200.0),
            number("cpu", "Procesor", "%", "Teraz 4%.").range(1.0, 100.0),
            number("ram", "Pamięć", "MB", "Teraz 210 MB.").range(64.0, 65_536.0),
            number("disk", "Dysk", "GB", "Teraz 84 MB.").range(1.0, 4_096.0),
            number("calls", "Połączenia na minutę", "", "Dziś najwięcej 96.").range(1.0, 10_000.0),
            number("tokens", "Tokeny modelu na minutę", "", "Dziś najwięcej 11 200.").range(0.0, 1e7),
        ];
        let limits = [("many", 2.0), ("cpu", 25.0), ("ram", 512.0), ("disk", 5.0), ("calls", 600.0), ("tokens", 40_000.0)].into_iter().fold(Form::new("limits", limits.into(), locale.clone()), |form, (id, most)| form.with(id, Value::Number(most)));
        let holders: Vec<Holder> = match addon.sort {
            Sort::Suite => vec![
                ("Wszyscy".into(), "gdy brak własnego prawa", "all", vec!["allow", "write", "read", "none", "read"], &[]),
                ("Lekarze".into(), "64 osoby", "group", vec!["", "", "write", "write", ""], &["Wszyscy"]),
                ("Rejestracja".into(), "18 osób", "group", vec!["", "delete", "", "", "none"], &["Wszyscy"]),
                ("Marek Nowak".into(), "Lekarze", "person", vec!["", "", "", "", "write"], &["Lekarze", "Wszyscy"]),
            ],
            Sort::Cameras => vec![
                ("Wszyscy".into(), "gdy brak własnego prawa", "all", vec!["deny", "deny", "deny", "deny"], &[]),
                ("Ochrona".into(), "9 osób", "group", vec!["allow", "allow", "allow", ""], &["Wszyscy"]),
                ("Technicy".into(), "5 osób", "group", vec!["allow", "allow", "", "allow"], &["Wszyscy"]),
            ],
            Sort::Plain => vec![("Wszyscy".into(), "gdy brak własnego prawa", "all", vec!["allow", "allow"], &[]), ("Lekarze".into(), "64 osoby", "group", vec!["", ""], &["Wszyscy"])],
        };
        let host = |name: &str, says, on| (Str::from(name.to_owned()), says, on);
        let tab = ["rights", "accounts", "tools", "limits", "log"].into_iter().find(|tab| has(tab)).unwrap_or("set");
        let shared = has("shared");
        let mut one = One {
            tab: tab.into(),
            reach,
            tools: match addon.sort {
                Sort::Suite => &OFFICE_TOOLS,
                Sort::Cameras => &CAMERA_TOOLS,
                Sort::Plain => &[],
            },
            shared,
            joined: true,
            set,
            limits,
            asked: Form::new("asked", Vec::new().into(), locale.clone()),
            open: Open::Nothing,
            models: match addon.sort {
                Sort::Suite => vec![("Streszczenia poczty", "Pisze krótkie podsumowania wiadomości", Some("Qwen3 32B"), true), ("Szkice odpowiedzi", "Proponuje odpowiedź na wiadomość", None, false)],
                Sort::Cameras => vec![("Wykrywanie osób", "Znajduje ludzi na obrazie", Some("YOLO 11"), true), ("Opis zdarzenia", "Mówi, co widać na nagraniu", Some("Qwen3-VL 30B"), true)],
                Sort::Plain => Vec::new(),
            },
            hosts: match addon.sort {
                Sort::Suite if addon.name.starts_with("Google") => vec![host("www.googleapis.com", "Terminy, poczta i pliki", true), host("accounts.google.com", "Logowanie", true)],
                Sort::Suite => vec![host("graph.microsoft.com", "Terminy, poczta, Teams i pliki", true), host("login.microsoftonline.com", "Logowanie", true)],
                Sort::Cameras => vec![host("10.20.0.0/24", "Kamery w budynku A", true), host("rtsp.kamery.example", "Kamera przy wjeździe", false)],
                Sort::Plain => Vec::new(),
            },
            strict: true,
            asking: true,
            request: addon.sort == Sort::Suite,
            outside_vectors: false,
            flow: FLOWS[0].into(),
            rights: Nested::new("rights", Grid::new(Rc::new(Memory::new(Vec::new())), Vec::new(), Options::default(), locale.clone())),
            accounts: Nested::new("accounts", accounts(now, &locale)),
            log: Nested::new("log", log(now, &locale)),
            who: Nested::new("who", People::new("Kto", Vec::new(), locale.clone())),
            holders,
            addon,
            now,
            locale,
        };
        one.rights = Nested::new("rights", one.table());
        one
    }

    /// Everybody who has a right set by hand, and what they may.
    fn table(&self) -> Grid {
        let sees = Field::new("see", "Widzi dodatek", FieldKind::Right(Right::Has));
        let rights: Vec<Field> = match self.addon.sort {
            Sort::Suite => std::iter::once(sees).chain(self.reach.iter().map(|(id, name, _)| Field::new(id, name.split(' ').next().unwrap_or(name), FieldKind::Right(Right::Level)))).collect(),
            Sort::Cameras => std::iter::once(sees).chain([("live", "Ogląda na żywo"), ("past", "Przegląda nagrania"), ("setup", "Ustawia kamery")].map(|(id, name)| Field::new(id, name, FieldKind::Right(Right::Has)))).collect(),
            Sort::Plain => vec![sees, Field::new("use", "Używa", FieldKind::Right(Right::Has))],
        };
        let icons = [Choice::new("all", "", Tone::Data(5)).icon("globe"), Choice::new("group", "", Tone::Data(1)).icon("users"), Choice::new("person", "", Tone::Data(4)).icon("user")];
        let mut shown = vec![Column::new("who", 220.0).grow(1.6).look(Look::Over { note: "about".into() }).role(Role::Title)];
        shown.extend(rights.iter().map(|field| Column::new(&field.id, 124.0).grow(1.0)));
        let mut fields = vec![Field::new("who", "Kto", FieldKind::Text).fixed(), Field::new("about", "", FieldKind::Text).fixed(), Field::new("icon", "", FieldKind::Choice(icons.to_vec().into())).fixed()];
        let many = rights.len();
        fields.extend(rights);
        let mut memory = Memory::new(fields);
        let id = |name: &str| Id::Text(name.to_owned().into());
        for (name, about, icon, rights, _) in &self.holders {
            let mut row = vec![Value::Text(name.clone()), Value::Text((*about).into()), Value::Text((*icon).into())];
            row.extend((0..many).map(|at| rights.get(at).filter(|right| !right.is_empty()).map_or(Value::Missing, |right| Value::Text((*right).into()))));
            memory.push(id(name), row);
        }
        for (name, .., above) in &self.holders {
            memory.inherits(&id(name), &above.iter().map(|name| id(name)).collect::<Vec<_>>());
        }
        let options = Options { label: "Prawa do dodatku".into(), on_phone: Some(View::List), edit: true, remove: true, bare: true, press_edits: true, icon: Some("icon".into()), noun: Some("osoba|osoby|osób".into()), ..Options::default() };
        Grid::new(Rc::new(memory), shown, options, self.locale.clone())
    }

    fn asks(&mut self, open: Open) {
        let form = |fields: Vec<Field>| Form::new("asked", fields.into(), self.locale.clone());
        let choice = |all: &[(&str, &str, &str)]| FieldKind::Choice(all.iter().map(|(id, name, about)| Choice::new(id, name, Tone::Plain).about(about)).collect());
        self.asked = match open {
            Open::Data => {
                let fields: Vec<Field> = std::iter::once(whose()).chain(registration(self.addon.name.starts_with("Microsoft"))).map(|field| if &*field.id == "key" { Field::new("key", "Nowy klucz tajny", FieldKind::Secret).about("Zostaw puste, żeby nie zmieniać.") } else { field }).collect();
                form(fields)
                    .with("whose", Value::Text(if self.shared { "shared" } else { "own" }.into()))
                    .with("back", back_address(&self.addon.name))
                    .with("tenant", Value::Text("11111111-2222-3333-4444-555555555555".into()))
                    .with("client", Value::Text("aaaa1111-22bb-33cc-44dd-555555555555".into()))
                    .with("until", Value::Time(self.now + 169 * DAY))
            }
            Open::Model(_) => form(vec![Field::new("model", "Model", choice(&[("Qwen3 32B", "Qwen3 32B", ""), ("Qwen3-VL 30B", "Qwen3-VL 30B", ""), ("Bielik 11B", "Bielik 11B", ""), ("Gemma 4 27B", "Gemma 4 27B", "")])).required()]).with("model", Value::Text("Qwen3 32B".into())),
            Open::Flow => form(vec![Field::new("flow", "Proces", choice(&FLOWS.map(|name| (name, name, "")))).required()]).with("flow", Value::Text(self.flow.clone())),
            Open::Host => form(vec![Field::new("host", "Adres", FieldKind::Text).required().hint("api.example.com")]),
            Open::Vectors => form(vec![
                Field::new("where", "Gdzie", choice(&[("own", "W tym programie", "Niczego nie trzeba ustawiać."), ("milvus", "Milvus", "Osobna baza, gdy danych jest bardzo dużo.")])).required(),
                Field::new("service", "Serwis Milvus", choice(&[("a", "milvus, szpital-02", ""), ("b", "Inny adres", "")])).required(),
            ])
            .with("where", Value::Text(if self.outside_vectors { "milvus" } else { "own" }.into()))
            .with("service", Value::Text("a".into())),
            _ => form(Vec::new()),
        };
        if open == Open::Who {
            let all = [("radiology", "Radiologia", "12 osób", true), ("office", "Administracja", "31 osób", true), ("olga", "Olga Mazur", "Rejestracja", false), ("ewa", "Ewa Lis", "Lekarze", false), ("piotr", "Piotr Sowa", "Technicy", false)];
            let who = all.into_iter().map(|(id, name, about, group)| Who::new(id, name, about).sort(if group { tentaflow_view::people::Sort::Group } else { tentaflow_view::people::Sort::Person }));
            self.who = Nested::new("who", People::new("Osoba albo grupa", who.collect(), self.locale.clone()).many());
        }
        self.open = open;
    }

    // ---- view -----------------------------------------------------------------

    fn settings(&self) -> Vec<Node<OneMsg>> {
        let mut all = Vec::new();
        if self.addon.sort == Sort::Suite {
            let fact = |name: &'static str, says: &str| (Str::from(name), text("", says.to_owned()));
            let mut left = vec![fact("Kto się loguje", if self.shared { "jedno wspólne konto" } else { "każdy swoim kontem" })];
            if self.shared {
                left.push(fact("Konto", if self.joined { "integracja@szpital.example" } else { "jeszcze niepołączone" }));
            }
            left.push(fact("Klucz tajny", &format!("ważny do {}", self.locale.short_day(self.locale.day_of(self.now + 169 * DAY)))));
            let card = parts::card("Logowanie".into(), Some(Button::new("Zmień").small().sends(OneMsg::Open('d', 0)))).child(parts::beside(300, [
                parts::facts(left),
                parts::facts([fact("Katalog (tenant)", "11111111-2222-3333-4444-555555555555"), fact("Aplikacja (client)", "aaaa1111-22bb-33cc-44dd-555555555555")]),
            ]));
            all.push(card);
        }
        if self.set.is_open() || !self.set.view(None).children.is_empty() {
            let suite = self.addon.sort == Sort::Suite;
            let save = Button::new("Zapisz").small().weight(if self.set.touched() { Weight::Main } else { Weight::Plain }).off(!self.set.touched()).sends(OneMsg::Save);
            let card = parts::card(if suite { "Na co najwięcej pozwalasz" } else { "Ustawienia" }.into(), Some(save)).child(self.set.view(None).map(OneMsg::Set));
            all.push(if suite { card.child(quiet("R czyta, W dodaje i zmienia, D usuwa. „Brak” wyłącza usługę u wszystkich.")) } else { card });
        }
        if !self.models.is_empty() {
            all.push(parts::card("Modele, z których korzysta".into(), None).child(things("Modele", self.models.iter().enumerate().map(|(at, (name, says, model, agreed))| {
                let line = Thing::new(*name, parts::tile("brain", Tone::Accent, ""), *name, *says);
                match model {
                    Some(model) if *agreed => line.state(quiet(*model)).does([Button::new("Zmień").small().sends(OneMsg::Open('m', at))]),
                    _ => line.state(parts::state(Tone::Warn, "czeka na zgodę".into())).does([Button::new("Odmów").small().weight(Weight::Quiet).sends(OneMsg::Refuse(at)), Button::new("Zezwól").small().sends(OneMsg::Open('m', at))]),
                }
            }))));
        }
        if self.addon.sort == Sort::Cameras {
            all.push(parts::card("Formularze i procesy".into(), None).child(things("Formularze", [Thing::new("form", parts::tile("workflow", Tone::Accent, ""), "Zgłoszenie z kamery", format!("Uruchamia proces „{}”", self.flow)).does([Button::new("Zmień").small().sends(OneMsg::Open('f', 0))])])));
        }
        if all.is_empty() {
            all.push(parts::nothing("settings", "Nic tu nie trzeba ustawiać".into(), "Ten dodatek działa od razu.".into(), None));
        }
        all
    }

    fn access(&self) -> Vec<Node<OneMsg>> {
        let mut all = Vec::new();
        if self.request {
            all.push(parts::card("Prośby o dostęp".into(), None).child(things("Prośby o dostęp", [Thing::new("olga", parts::face("Olga Mazur"), "Olga Mazur", "Prosi o Teams, wczoraj 14:20")
                .does([Button::new("Odmów").small().weight(Weight::Quiet).sends(OneMsg::Request(false)), Button::new("Zezwól").small().weight(Weight::Main).sends(OneMsg::Request(true))])])));
        }
        all.push(
            parts::card("Kto i co może".into(), Some(Button::new("Dodaj osobę lub grupę").icon("plus").small().sends(OneMsg::Open('w', 0))))
                .child(self.rights.view(OneMsg::Rights))
                .child(quiet("Ustawienie osoby jest ważniejsze niż ustawienie grupy. Administrator zawsze może wszystko.")),
        );
        all.push(parts::framed([things("Prośby", [Thing::new("ask", parts::tile("message", Tone::Accent, ""), "Można prosić o dostęp", "Kto nie widzi dodatku, może poprosić o niego administratora").does([parts::toggle(self.asking, "Można prosić o dostęp", OneMsg::Turn('a'))])])]));
        all
    }

    fn people(&self) -> Vec<Node<OneMsg>> {
        if !self.shared {
            return vec![self.accounts.view(OneMsg::Accounts)];
        }
        let card = parts::card("Wspólne konto".into(), None);
        let line = Thing::new("shared", parts::tile("users", Tone::Accent, ""), "integracja@szpital.example", "Pracują na nim wszyscy, którzy widzą dodatek");
        vec![card.child(things("Wspólne konto", [if self.joined {
            line.state(parts::state(Tone::Good, "działa".into())).does([Button::new("Odłącz").small().weight(Weight::Quiet).sends(OneMsg::Open('l', 0)), Button::new("Zmień konto").small().sends(OneMsg::Open('s', 0))])
        } else {
            Thing::new("shared", parts::tile("users", Tone::Accent, ""), "Konto nie jest połączone", "Do tego czasu dodatek nic nie pokaże").does([Button::new("Połącz").small().weight(Weight::Main).sends(OneMsg::Open('s', 0))])
        }]))]
    }

    fn abilities(&self) -> Vec<Node<OneMsg>> {
        vec![parts::card("Co potrafi".into(), None)
            .child(things("Co potrafi", self.tools.iter().enumerate().map(|(at, (name, says, _))| Thing::new(*name, parts::tile("zap", Tone::Accent, ""), *name, *says).opens(OneMsg::Open('t', at)))))
            .child(quiet("Korzystają z tego agenci i przepływy, zawsze z prawami osoby, dla której pracują."))]
    }

    fn resources(&self) -> Vec<Node<OneMsg>> {
        let tile = |glyph| parts::tile(glyph, Tone::Accent, "");
        let touched = self.limits.touched();
        let save = Button::new("Zapisz").small().weight(if touched { Weight::Main } else { Weight::Plain }).off(!touched).sends(OneMsg::SaveLimits);
        let strict = Thing::new("strict", tile("shield"), "Tylko adresy z tej listy", "Inne połączenia są odcinane").does([parts::toggle(self.strict, "Tylko adresy z tej listy", OneMsg::Turn('s'))]);
        let hosts = self.hosts.iter().enumerate().map(|(at, (name, says, on))| {
            let line = Thing::new(name.clone(), tile("globe"), name.clone(), *says);
            if *on { line.state(parts::state(Tone::Good, "dozwolony".into())) } else { line.state(parts::state(Tone::Warn, "czeka na zgodę".into())).does([Button::new("Zezwól").small().sends(OneMsg::Turn(char::from(b'0' + at as u8)))]) }
        });
        let fact = |name: &'static str, says: &'static str| (Str::from(name), text("", says));
        let mut data = parts::card("Dane".into(), None).child(parts::beside(300, [parts::facts([fact("Baza", "84 MB, 12 tabel"), fact("Ustawienia i stan", "318 wpisów")]), parts::facts(if self.addon.sort == Sort::Cameras { vec![fact("Nagrania", "1,2 TB, 48 kamer"), fact("Opisy obrazów", "2,4 mln")] } else { vec![fact("Pliki", "brak")] })]));
        if self.addon.sort == Sort::Cameras {
            data = data.child(things("Dane", [Thing::new("vectors", tile("database"), "Baza do wyszukiwania po opisie", if self.outside_vectors { "Milvus, szpital-02" } else { "W tym programie" }).does([Button::new("Zmień").small().sends(OneMsg::Open('v', 0))])]));
        }
        let node = |name: &'static str, says: &'static str, tone, state: &'static str| Thing::new(name, tile("host"), name, says).state(parts::state(tone, state.into()));
        vec![
            parts::card("Ile może zużyć".into(), Some(save)).child(self.limits.view(None).map(OneMsg::Limits)),
            parts::card("Połączenia z siecią".into(), Some(Button::new("Dodaj adres").icon("plus").small().sends(OneMsg::Open('h', 0)))).child(things("Połączenia z siecią", hosts)).child(things("Ograniczenie", [strict])),
            data,
            parts::card("Serwery".into(), None).child(things("Serwery", [node("szpital-01", "Ten serwer", Tone::Good, "gotowy"), node("szpital-02", "Ta sama wersja", Tone::Good, "gotowy"), node("szpital-gpu", "Dodatek nie działa na tym systemie", Tone::Plain, "pominięty")])),
        ]
    }

    fn window(&self) -> Option<Node<OneMsg>> {
        let l = &self.locale;
        let foot = |does: &str| [Button::new("Anuluj").weight(Weight::Quiet).sends(OneMsg::Close), Button::new(does).weight(Weight::Main).sends(OneMsg::Yes)];
        let form = |only: Option<&[Str]>| self.asked.view(only).map(OneMsg::Asked);
        let small = |key, title: Str, glyph, inside: Node<OneMsg>, does: &str| Window::new(key, title).icon(glyph).size(Size::Small).child(inside).foot(foot(does)).enter(OneMsg::Yes).node(l, OneMsg::Close);
        Some(match self.open {
            Open::Nothing => return None,
            Open::Menu => {
                let line = |glyph, says: String, class, message| parts::item(Some(glyph), says, class).sends(On::Press, message);
                menu("more", "Więcej", OneMsg::Close)
                    .maybe(self.addon.newer.map(|(version, _)| line("download", format!("Aktualizuj do {version}"), "", OneMsg::Tell("update"))))
                    .child(line("copy", "Zrób kopię".into(), "", OneMsg::Tell("copy")))
                    .maybe(self.addon.on.then(|| line("refresh", "Uruchom od nowa".into(), "", OneMsg::Reload)))
                    .maybe(self.addon.on.then(|| line("power", "Wyłącz".into(), "", OneMsg::Tell("turn"))))
                    .child(line("trash", "Odinstaluj".into(), "is-danger", OneMsg::Tell("remove")))
            }
            Open::Data => Window::new("data", "Logowanie").icon("key").child(form(None)).foot(foot("Zapisz")).keeps(self.asked.touched()).node(l, OneMsg::Close),
            Open::Model(at) => small("model", self.models[at].0.into(), "brain", form(None), if self.models[at].3 { "Zapisz" } else { "Zezwól" }),
            Open::Tool(at) => {
                let (name, says, needs) = self.tools[at];
                Window::new("tool", name)
                    .icon("zap")
                    .size(Size::Small)
                    .child(text("tv-window__says", says))
                    .child(parts::part("Co trzeba podać", "", parts::facts(needs.iter().map(|(name, says)| (Str::from(*name), text("", *says))))))
                    .foot([Button::new("Zamknij").sends(OneMsg::Close)])
                    .node(l, OneMsg::Close)
            }
            Open::Host => small("host", "Dodaj adres".into(), "globe", form(None), "Zezwól"),
            Open::Flow => small("flow", "Zgłoszenie z kamery".into(), "workflow", form(None), "Zapisz"),
            Open::Vectors => {
                let outside = picked(&self.asked, "where").is_some_and(|own| &*own == "milvus");
                small("vectors", "Baza do wyszukiwania po opisie".into(), "database", form(Some(&["where".into(), "service".into()][..if outside { 2 } else { 1 }])), "Zapisz")
            }
            Open::Who => Window::new("who", "Dodaj osobę lub grupę")
                .icon("user-plus")
                .child(parts::labelled("Osoba albo grupa", "Prawa ustawisz zaraz w tabeli.", self.who.view(OneMsg::People)))
                .foot(foot("Dodaj"))
                .node(l, OneMsg::Close),
            Open::Shared => {
                let place = self.addon.name.split(' ').next().unwrap_or("").to_owned();
                Window::new("shared", "Połącz wspólne konto").icon("link").keeps(true).child(busy::awaits(format!("Dokończ logowanie w oknie {place}"), "To okno zamknie się samo.")).foot([Button::new("Anuluj").weight(Weight::Quiet).sends(OneMsg::Close)]).node(l, OneMsg::Close)
            }
            Open::Leave => question(l, "Odłączyć wspólne konto?", "Wszyscy przestaną widzieć w programie dane z tego konta.", "Odłącz", true, OneMsg::Yes, OneMsg::Close),
        })
    }

    fn yes(&mut self, cx: &mut Cx<OneMsg>) {
        let only: Option<Vec<Str>> = (self.open == Open::Vectors).then(|| if picked(&self.asked, "where").is_some_and(|own| &*own == "milvus") { vec!["where".into(), "service".into()] } else { vec!["where".into()] });
        if self.asked.read(only.as_deref(), cx).is_none() {
            return;
        }
        let word = |field| picked(&self.asked, field).unwrap_or_default();
        let mut says = Str::from("Zapisano");
        match self.open {
            Open::Data => {
                let shared = &*word("whose") == "shared";
                self.joined = self.joined && shared == self.shared;
                self.shared = shared;
            }
            Open::Model(at) => {
                let model = word("model");
                let chosen = ["Qwen3 32B", "Qwen3-VL 30B", "Bielik 11B", "Gemma 4 27B"].into_iter().find(|own| **own == *model);
                (self.models[at].2, self.models[at].3) = (chosen, true);
            }
            Open::Host => self.hosts.push((word("host"), "Dodany przez administratora", true)),
            Open::Flow => self.flow = word("flow"),
            Open::Vectors => self.outside_vectors = &*word("where") == "milvus",
            Open::Who => {
                let many = 1 + self.reach.len().max(if self.addon.sort == Sort::Cameras { 3 } else { 1 });
                let new: Vec<Holder> = self.who.chosen().iter().map(|who| (who.name.clone(), if who.name.contains(' ') { "osoba" } else { "grupa" }, if who.name.contains(' ') { "person" } else { "group" }, vec![""; many], &["Wszyscy"][..])).collect();
                self.holders.extend(new);
                self.rights = Nested::new("rights", self.table());
                says = "Dodano. Ustaw teraz prawa w tabeli".into();
            }
            Open::Leave => {
                self.joined = false;
                says = "Odłączono wspólne konto".into();
            }
            _ => {}
        }
        self.open = Open::Nothing;
        cx.say(Say::good(says));
    }
}

/// Who connected an account of their own.
fn accounts(now: i64, locale: &Locale) -> Grid {
    let states = [Choice::new("ok", "działa", Tone::Good), Choice::new("old", "wygasło", Tone::Warn), Choice::new("ask", "czeka na zgodę", Tone::Info)];
    let mut memory = Memory::new(vec![
        Field::new("who", "Osoba", FieldKind::Person),
        Field::new("account", "Konto", FieldKind::Text),
        Field::new("since", "Połączone od", FieldKind::Time { clock: false }),
        Field::new("used", "Ostatnio użyte", FieldKind::Time { clock: true }),
        Field::new("state", "Stan", FieldKind::Choice(states.into())),
    ])
    .read_only();
    let people = [("Anna Kowalska", "anna.kowalska"), ("Marek Nowak", "marek.nowak"), ("Olga Mazur", "olga.mazur"), ("Ewa Lis", "ewa.lis"), ("Tomasz Zieliński", "tomasz.zielinski"), ("Piotr Sowa", "piotr.sowa"), ("Julia Wrona", "julia.wrona")];
    for at in 0..142usize {
        let (name, address) = people[at % people.len()];
        let again = at / people.len();
        let (name, address) = if again == 0 { (name.to_owned(), address.to_owned()) } else { (format!("{name} {}", again + 1), format!("{address}{}", again + 1)) };
        let state = match at % 29 { 3 => "old", 11 => "ask", _ => "ok" };
        memory.push(Id::Number(at as u64), vec![Value::Text(name.into()), Value::Text(format!("{address}@szpital.example").into()), Value::Time(now - (118 - at as i64 % 90) * DAY), Value::Time(now - (35 + at as i64 * 47) * MINUTE), Value::Text(state.into())]);
    }
    let columns = vec![
        Column::new("who", 200.0).grow(1.2).role(Role::Title),
        Column::new("account", 220.0).grow(1.2).role(Role::Note),
        Column::new("since", 130.0).look(Look::Moment),
        Column::new("used", 150.0).look(Look::Moment),
        Column::new("state", 140.0).role(Role::State),
    ];
    let options = Options {
        label: "Połączone konta".into(),
        on_phone: Some(View::List),
        search: true,
        sort: true,
        filter: true,
        resize: true,
        select: Select::Many,
        noun: Some("konto|konta|kont".into()),
        actions: vec![Action::new("leave", "Odłącz", "logout").danger().on(Rows::Any)],
        ..Options::default()
    };
    Grid::new(Rc::new(memory), columns, options, locale.clone())
}

/// What the addon did, and for whom.
fn log(now: i64, locale: &Locale) -> Grid {
    let states = [Choice::new("ok", "udało się", Tone::Good), Choice::new("warn", "z uwagą", Tone::Warn), Choice::new("bad", "błąd", Tone::Bad)];
    let mut memory = Memory::new(vec![
        Field::new("when", "Kiedy", FieldKind::Time { clock: true }),
        Field::new("what", "Co", FieldKind::Text),
        Field::new("who", "Dla kogo", FieldKind::Person),
        Field::new("says", "Szczegóły", FieldKind::Text),
        Field::new("state", "Wynik", FieldKind::Choice(states.into())),
    ])
    .read_only();
    let done = [
        ("Pokaż terminy", "Anna Kowalska", "14 terminów z 3 kalendarzy", "ok"),
        ("Szukaj w poczcie", "Marek Nowak", "7 wiadomości", "ok"),
        ("Dodaj termin", "Anna Kowalska", "Konsylium, 28 grudnia 9:00", "ok"),
        ("Wyślij wiadomość", "Olga Mazur", "Microsoft poprosił, żeby zwolnić. Wysłano za drugim razem", "warn"),
        ("Pobierz plik", "Ewa Lis", "Brak prawa do pliku", "bad"),
        ("Napisz na Teams", "Marek Nowak", "Kanał Dyżury", "ok"),
    ];
    for at in 0..240usize {
        let (what, who, says, state) = done[(at * 7 + at / 5) % done.len()];
        memory.push(Id::Number(at as u64), vec![Value::Time(now - (3 + at as i64 * 13) * MINUTE), Value::Text(what.into()), Value::Text(who.into()), Value::Text(says.into()), Value::Text(state.into())]);
    }
    let columns = vec![
        Column::new("when", 130.0).look(Look::Moment),
        Column::new("what", 170.0).role(Role::Title),
        Column::new("who", 170.0),
        Column::new("says", 260.0).grow(1.0).role(Role::Note),
        Column::new("state", 120.0).role(Role::State),
    ];
    let options = Options { label: "Dziennik".into(), on_phone: Some(View::List), search: true, sort: true, filter: true, resize: true, noun: Some("wpis|wpisy|wpisów".into()), ..Options::default() };
    Grid::new(Rc::new(memory), columns, options, locale.clone())
}

impl Control for One {
    type Msg = OneMsg;

    fn view(&self) -> Node<OneMsg> {
        let addon = &self.addon;
        let mut all = vec![Tab::new("set", "Ustawienia"), Tab::new("rights", "Dostęp")];
        if addon.sort == Sort::Suite {
            let accounts = Tab::new("accounts", if self.shared { "Wspólne konto" } else { "Połączone konta" });
            all.push(if self.shared { accounts } else { accounts.count(142) });
        }
        if !self.tools.is_empty() {
            all.push(Tab::new("tools", "Co potrafi"));
        }
        all.extend([Tab::new("limits", "Zasoby"), Tab::new("log", "Dziennik")]);
        let state = if addon.lacks.is_some() { parts::state(Tone::Warn, "nie działa".into()) } else if addon.on { parts::state(Tone::Good, "włączony".into()) } else { parts::state(Tone::Plain, "wyłączony".into()) };
        let head = Head::new(addon.name.clone())
            .icon(addon.icon, Family::Data)
            .about(format!("{}. Wersja\u{a0}{}.", addon.about, addon.version))
            .state(state)
            .trail(trail("Gdzie jesteś", &[("Addons".into(), OneMsg::Back)], addon.name.clone()))
            .does((!addon.on).then(|| Button::new("Włącz").icon("power").weight(Weight::Main).sends(OneMsg::Tell("turn"))).into_iter().chain([
                Button::new("Więcej").icon("more").bare().sends(OneMsg::Open('+', 0)).key("more").attr("aria-haspopup", "menu"),
            ]))
            .tabs(tabs(addon.name.clone(), &all, &self.tab, OneMsg::Tab));
        let note = if let Some(lacks) = addon.lacks {
            Some(parts::note(Tone::Warn, lacks.into(), "Wpisz go w ustawieniach poniżej, a dodatek zacznie działać.".into(), None))
        } else {
            addon.newer.map(|(version, says)| parts::note(Tone::Info, format!("Jest wersja {version}").into(), says.into(), Some(Button::new("Aktualizuj").small().sends(OneMsg::Tell("update")))))
        };
        let body = match &*self.tab {
            "rights" => self.access(),
            "accounts" => self.people(),
            "tools" => self.abilities(),
            "limits" => self.resources(),
            "log" => vec![self.log.view(OneMsg::Log)],
            _ => self.settings(),
        };
        let note = note.filter(|_| &*self.tab == "set");
        boxed("").child(page(head, note.into_iter().chain([parts::stack(body).key(self.tab.clone())]))).maybe(self.window())
    }

    fn update(&mut self, message: OneMsg, cx: &mut Cx<OneMsg>) {
        match message {
            OneMsg::Back => cx.emit("back", Vec::new()),
            OneMsg::Tab(tab) => self.tab = tab,
            OneMsg::Tell(what) => {
                self.open = Open::Nothing;
                cx.emit(what, Vec::new());
            }
            OneMsg::Open(what, at) => {
                self.asks(match what {
                    '+' => Open::Menu,
                    'd' => Open::Data,
                    'm' => Open::Model(at),
                    't' => Open::Tool(at),
                    'h' => Open::Host,
                    'f' => Open::Flow,
                    'v' => Open::Vectors,
                    'w' => Open::Who,
                    's' => Open::Shared,
                    _ => Open::Leave,
                });
                if self.open == Open::Shared {
                    cx.after(SIGNS_IN_MS, OneMsg::Joined);
                }
            }
            OneMsg::Close => self.open = Open::Nothing,
            OneMsg::Reload => {
                self.open = Open::Nothing;
                cx.say(Say::good(format!("{} działa od nowa", self.addon.name)));
            }
            OneMsg::Set(message) => cx.inside(OneMsg::Set, |cx| self.set.update(message, cx)),
            OneMsg::Limits(message) => cx.inside(OneMsg::Limits, |cx| self.limits.update(message, cx)),
            OneMsg::Asked(message) => cx.inside(OneMsg::Asked, |cx| self.asked.update(message, cx)),
            OneMsg::Save => {
                if self.set.read(None, cx).is_some() {
                    self.addon.lacks = None;
                    cx.say(Say::good("Zapisano"));
                }
            }
            OneMsg::SaveLimits => {
                if self.limits.read(None, cx).is_some() {
                    cx.say(Say::good("Zapisano"));
                }
            }
            OneMsg::Yes => self.yes(cx),
            OneMsg::Joined if self.open == Open::Shared => {
                (self.joined, self.open) = (true, Open::Nothing);
                cx.say(Say::good("Połączono wspólne konto"));
            }
            OneMsg::Joined => cx.draw = false,
            OneMsg::Refuse(at) => {
                self.models.remove(at);
                cx.say(Say::good("Odmówiono. Dodatek działa dalej, bez tej funkcji"));
            }
            OneMsg::Request(yes) => {
                self.request = false;
                cx.say(Say::good(if yes { "Olga Mazur ma już dostęp do Teams" } else { "Odmówiono" }));
            }
            OneMsg::Turn('a') => self.asking = !self.asking,
            OneMsg::Turn('s') => self.strict = !self.strict,
            OneMsg::Turn(at) => {
                if let Some(host) = self.hosts.get_mut((at as u8 - b'0') as usize) {
                    host.2 = true;
                    cx.say(Say::good("Dodatek może się łączyć"));
                }
            }
            OneMsg::Rights(message) => drop(self.rights.update(message, cx, OneMsg::Rights)),
            OneMsg::Accounts(message) => drop(self.accounts.update(message, cx, OneMsg::Accounts)),
            OneMsg::Log(message) => drop(self.log.update(message, cx, OneMsg::Log)),
            OneMsg::People(message) => drop(self.who.update(message, cx, OneMsg::People)),
        }
    }
}
