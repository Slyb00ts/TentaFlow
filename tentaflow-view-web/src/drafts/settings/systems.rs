// =============================================================================
// File: tentaflow-view-web/src/drafts/settings/systems.rs
// Purpose: The systems flows and processes may call: how to reach each of them,
//          how to sign in there, and who may use it. Everything about one stands
//          beside the list; a new one is made in steps from its own description.
// =============================================================================

use std::rc::Rc;

use tentaflow_view::data::{Field, FieldKind, Memory, Tone, Value, Wants};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::node::text;
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::{question, Window};
use tentaflow_view::wizard::{Step, Wizard, WizardMsg};
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Say, Str};

use super::super::picked;
use super::signin::choices;
use super::{Part, ANSWER_MS, MINUTE};

const LOGINS: [(&str, &str); 6] = [("none", "Bez logowania"), ("password", "Użytkownik i hasło"), ("message", "Użytkownik i hasło w wiadomości"), ("key", "Klucz w nagłówku"), ("token", "Stały token"), ("app", "OAuth2, konto aplikacji")];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Is {
    Works(u32),
    /// Nobody typed the password on this server yet.
    NoSecret,
    Down(i64),
    Off,
}

struct System {
    name: Str,
    soap: bool,
    address: &'static str,
    login: &'static str,
    is: Is,
    who: Vec<Str>,
    uses: Vec<(&'static str, &'static str)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Seen {
    Link,
    Access,
    More,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Check {
    Not,
    Goes,
    Good(u32),
    Bad,
}

#[derive(Clone, Debug)]
pub enum SystemsMsg {
    Open(usize),
    Close,
    See(char),
    Form(FormMsg),
    Check,
    Checked,
    Save,
    Remove,
    Removed,
    Keep,
    Add,
    Wizard(WizardMsg),
}

pub struct Systems {
    locale: Locale,
    all: Vec<System>,
    one: Option<usize>,
    seen: Seen,
    form: Form,
    check: Check,
    asks: bool,
    wizard: Option<Nested<Wizard>>,
}

fn who() -> Field {
    Field::new("who", "Kto może używać", FieldKind::Tags).about("Osoby, grupy i konta usługowe. Administrator może zawsze.").hint("Wpisz osobę albo grupę")
}

fn secret(login: &str) -> &'static str {
    match login {
        "key" => "Klucz",
        "token" => "Token",
        "app" => "Sekret klienta",
        _ => "Hasło",
    }
}

fn form(one: &System, locale: &Locale) -> Form {
    let kept = if one.is == Is::NoSecret { "" } else { "zapisane, wpisz tylko nowe" };
    let fields = vec![
        Field::new("on", "Włączona", FieldKind::Bool).about("Wyłączonej nie wywoła żaden przepływ."),
        Field::new("name", "Nazwa", FieldKind::Text).required(),
        Field::new("address", "Adres", FieldKind::Text).required(),
        Field::new("inside", "To system w sieci szpitala", FieldKind::Bool).about("Bez tego połączenie z siecią wewnętrzną jest odrzucane."),
        Field::new("login", "Sposób", choices(&LOGINS)).required(),
        Field::new("header", "Nazwa nagłówka", FieldKind::Text).required().hint("X-Api-Key"),
        Field::new("user", "Użytkownik", FieldKind::Text).required(),
        Field::new("gives", "Adres, który wydaje token", FieldKind::Text).required().hint("https://"),
        Field::new("client", "Identyfikator klienta", FieldKind::Text).required(),
        Field::new("scope", "Zakres", FieldKind::Text).about("Jeśli usługa go wymaga."),
        Field::new("secret", secret(one.login), FieldKind::Secret).hint(kept),
        Field::new("digest", "Wysyłaj skrót zamiast hasła", FieldKind::Bool).about("Gdy wymaga tego usługa. Hasła nie ma wtedy w wiadomości."),
        who(),
        Field::new("time", "Dodawaj czas wysłania", FieldKind::Bool).about("Usługa odrzuci wtedy wiadomość starszą niż kilka minut."),
        Field::new("numbers", "Dodawaj numer wiadomości i adresy", FieldKind::Bool).about("WS-Addressing. Program robi to sam, gdy usługa ma odesłać wynik później."),
        Field::new("most", "Największa odpowiedź", FieldKind::Bytes).required().about("Większą blok odrzuci i napisze dlaczego."),
        Field::new("path", "Ścieżka do sprawdzenia", FieldKind::Text).about("Puste: sam adres usługi.").hint("/health"),
        Field::new("back", "Nasz adres dla tej usługi", FieldKind::Text).about("Gdy usługa sama odsyła wynik później."),
        Field::new("authority", "Własny urząd certyfikatów", FieldKind::File(Wants::ends(&["pem", "crt"]))).about("Urząd, który podpisał certyfikat tej usługi."),
    ];
    Form::new("system", fields.into(), locale.clone())
        .with("on", Value::Bool(one.is != Is::Off))
        .with("name", Value::Text(one.name.clone()))
        .with("address", Value::Text(one.address.into()))
        .with("inside", Value::Bool(one.address.contains("szpital")))
        .with("login", Value::Text(one.login.into()))
        .with("user", Value::Text("tentaflow".into()))
        .with("header", Value::Text("X-Api-Key".into()))
        .with("who", Value::Many(one.who.clone().into()))
        .with("time", Value::Bool(one.soap))
        .with("most", Value::Number(4e6))
}

fn wizard(step: usize, locale: &Locale) -> Wizard {
    let from = Field::new("from", "Adres usługi albo jej opisu", FieldKind::Text).about("Da go firma, która prowadzi tamten system. Program sam rozpozna SOAP i REST.").hint("https://lis.szpital.example/ws?wsdl");
    let fields = vec![
        from,
        Field::new("file", "Albo plik z opisem", FieldKind::File(Wants::ends(&["wsdl", "xml", "json", "yaml", "zip"]))).hint("WSDL, OpenAPI albo ZIP z kilkoma plikami"),
        Field::new("inside", "To system w sieci szpitala", FieldKind::Bool).about("Bez tego połączenie z siecią wewnętrzną jest odrzucane."),
        Field::new("name", "Nazwa", FieldKind::Text).required().about("Pod nią wybiera się usługę w przepływach."),
        Field::new("port", "Wejście do usługi", choices(&[("one", "LisPort, SOAP 1.2, 24 czynności"), ("two", "LisPortStary, SOAP 1.1, 19 czynności")])).required().about("Pierwsze pasuje w większości przypadków."),
        Field::new("login", "Sposób logowania", choices(&LOGINS)).required().about("Tak wymaga opis tej usługi."),
        Field::new("user", "Użytkownik", FieldKind::Text).required(),
        Field::new("secret", "Hasło", FieldKind::Secret).required().about("Trafia do zaszyfrowanego magazynu i nikt go już nie odczyta."),
        who(),
    ];
    let steps = vec![
        Step::new("Skąd", "Z jakim systemem się łączymy?", &["from", "file", "inside"]),
        Step::new("Usługa", "To usługa SOAP. Wczytano 24 czynności", &["name", "port"]).about("Laboratorium, wersja opisu 3.4, z 2 czerwca 2026."),
        Step::new("Logowanie", "Jak się tam logujemy?", &["login", "user", "secret"]),
        Step::new("Dostęp", "Czyje przepływy mogą jej używać?", &["who"]),
        Step::new("Koniec", "Sprawdzimy połączenie i dodamy", &[]),
    ];
    let wizard = Wizard::new(Rc::new(Memory::new(fields)), "Dodaj system", "Dodaj", steps, locale.clone())
        .icon("link")
        .with("inside", Value::Bool(true))
        .with("name", Value::Text("Laboratorium (LIS)".into()))
        .with("port", Value::Text("one".into()))
        .with("login", Value::Text("message".into()));
    let wizard = if step > 0 { wizard.with("from", Value::Text("https://lis.szpital.example/ws?wsdl".into())).with("user", Value::Text("tentaflow".into())).with("who", Value::Many(vec!["Zespół laboratorium".into()].into())) } else { wizard };
    wizard.at_step(step)
}

impl Systems {
    pub fn new(locale: Locale, now: i64, has: &dyn Fn(&str) -> bool) -> Systems {
        let system = |name: &str, soap, address, login, is, who: &[&str], uses: &[(&'static str, &'static str)]| System { name: name.into(), soap, address, login, is, who: who.iter().map(|who| Str::from(*who)).collect(), uses: uses.to_vec() };
        let all = if has("empty") {
            Vec::new()
        } else {
            vec![
                system("Szpitalny system informacyjny (HIS)", true, "https://his.szpital.example/ws/pacjent", "message", Is::Works(84), &["Zespół informatyki", "konto: rejestracja"], &[("workflow", "Przyjęcie pacjenta"), ("workflow", "Wypis"), ("flow", "Karta informacyjna")]),
                system("Archiwum obrazów (PACS)", false, "https://pacs.szpital.example/dicom-web", "key", Is::Works(31), &["Zakład Radiologii"], &[("workflow", "Opis badania")]),
                system("Apteka szpitalna", false, "https://apteka.szpital.example/api", "app", Is::Down(now - 18 * MINUTE), &["Apteka"], &[("workflow", "Zamówienie leków")]),
                system("Rejestr świadczeń", false, "https://rejestr.example/api/v2", "password", Is::NoSecret, &[], &[]),
                system("Kadry", true, "https://kadry.szpital.example/soap", "password", Is::Off, &["Kadry"], &[]),
            ]
        };
        let mut systems = Systems { form: Form::new("system", Vec::new().into(), locale.clone()), all, one: None, seen: Seen::Link, check: Check::Not, asks: has("remove"), wizard: None, locale };
        if ["one", "access", "more", "bad", "remove"].iter().any(|word| has(word)) {
            systems.opens(if has("bad") { 2 } else { 0 });
            systems.seen = if has("access") { Seen::Access } else if has("more") { Seen::More } else { Seen::Link };
            systems.check = if has("bad") { Check::Bad } else { Check::Good(84) };
        }
        if let Some(step) = (0..5).find(|step| has(&format!("add{step}"))) {
            systems.wizard = Some(Nested::new("wizard", wizard(step, &systems.locale)));
        }
        systems
    }

    fn opens(&mut self, at: usize) {
        self.form = form(&self.all[at], &self.locale);
        (self.one, self.seen, self.check) = (Some(at), Seen::Link, Check::Not);
    }

    fn line(&self, at: usize) -> Thing<SystemsMsg> {
        let one = &self.all[at];
        let tone = if one.soap { Tone::Data(1) } else { Tone::Data(2) };
        let state = match one.is {
            Is::Works(_) => parts::state(Tone::Good, "działa".into()),
            Is::NoSecret => parts::state(Tone::Warn, "brakuje hasła".into()),
            Is::Down(since) => parts::state(Tone::Bad, format!("nie odpowiada od {}", self.locale.when(since, true)).into()),
            Is::Off => parts::state(Tone::Plain, "wyłączona".into()),
        };
        let uses = if one.uses.is_empty() { "nikt jej nie używa".into() } else { self.locale.count_of("przepływ|przepływy|przepływów", one.uses.len()) };
        Thing::new(one.name.clone(), parts::tile("link", tone, ""), one.name.clone(), format!("{}, {}, {uses}", if one.soap { "SOAP" } else { "REST" }, one.address.trim_start_matches("https://").split('/').next().unwrap_or(""))).state(state).opens(SystemsMsg::Open(at))
    }

    fn fields_of_login(&self) -> &'static [&'static str] {
        match picked(&self.form, "login").as_deref().unwrap_or("none") {
            "none" => &["login"],
            "key" => &["login", "header", "secret"],
            "token" => &["login", "secret"],
            "app" => &["login", "gives", "client", "scope", "secret"],
            "message" => &["login", "user", "secret", "digest"],
            _ => &["login", "user", "secret"],
        }
    }

    fn details(&self, at: usize) -> Node<SystemsMsg> {
        let one = &self.all[at];
        let only = |ids: &[&str]| self.form.view(Some(&ids.iter().map(|id| Str::from(*id)).collect::<Vec<_>>())).map(SystemsMsg::Form);
        let see = |seen: Seen, says: &str, letter| (None, Str::from(says), self.seen == seen, SystemsMsg::See(letter));
        let views = parts::switcher(one.name.clone(), [see(Seen::Link, "Połączenie", 'l'), see(Seen::Access, "Dostęp", 'a'), see(Seen::More, "Więcej", 'm')]);
        let check = match self.check {
            Check::Good(ms) => Some(parts::note(Tone::Good, "Połączenie działa".into(), format!("Usługa odpowiedziała po {ms} ms.").into(), None)),
            Check::Bad => Some(parts::note(Tone::Bad, "Nic nie odbiera pod tym adresem".into(), "Sprawdź port, zaporę i to, czy usługa działa.".into(), None)),
            _ => None,
        };
        let body = match self.seen {
            Seen::Link => vec![only(&["on", "name", "address", "inside"]), parts::part("Logowanie", "", only(self.fields_of_login()))],
            Seen::Access => {
                let uses = if one.uses.is_empty() {
                    text("tv-hint", "Nie używa jej jeszcze żaden przepływ ani proces.")
                } else {
                    things("Używają jej", one.uses.iter().map(|(glyph, name)| Thing::new(*name, parts::tile(glyph, Tone::Data(1), ""), *name, if *glyph == "flow" { "proces" } else { "przepływ" })))
                };
                vec![only(&["who"]), parts::part("Używają jej", "", uses)]
            }
            Seen::More => {
                let soap = one.soap.then(|| parts::part("Zabezpieczenia wiadomości", "Włącz, gdy wymaga tego usługa.", only(&["time", "numbers"])));
                soap.into_iter().chain([only(&["most", "path", "back", "authority"])]).collect()
            }
        };
        let window = Window::new("system", one.name.clone()).icon("link").child(views).maybe(check);
        body.into_iter()
            .fold(window, Window::child)
            .apart(Button::new("Usuń").icon("trash").weight(Weight::Quiet).sends(SystemsMsg::Remove))
            .foot([
                Button::new("Sprawdź połączenie").busy(self.check == Check::Goes).sends(SystemsMsg::Check),
                Button::new("Anuluj").weight(Weight::Quiet).sends(SystemsMsg::Close),
                Button::new("Zapisz").weight(Weight::Main).off(!self.form.touched()).sends(SystemsMsg::Save),
            ])
            .keeps(self.form.touched())
            .node(&self.locale, SystemsMsg::Close)
    }
}

impl Part for Systems {
    fn state(&self) -> (Tone, Str) {
        let down = self.all.iter().filter(|one| matches!(one.is, Is::Down(_))).count();
        match (down, self.all.len()) {
            (_, 0) => (Tone::Plain, "żadnego".into()),
            (0, many) => (Tone::Plain, self.locale.count_of("system|systemy|systemów", many).into()),
            (down, many) => (Tone::Bad, format!("{down} z {many} nie odpowiada").into()),
        }
    }

    fn also(&self) -> &'static [&'static str] {
        &["Usługi SOAP i REST"]
    }
}

impl Control for Systems {
    type Msg = SystemsMsg;

    fn view(&self) -> Node<SystemsMsg> {
        let add = |weight| Button::new("Dodaj system").icon("plus").weight(weight);
        let list = if self.all.is_empty() {
            parts::framed([parts::nothing("link", "Nie ma jeszcze żadnego systemu".into(), "Dodaj ten, z którym mają się łączyć przepływy i procesy.".into(), Some(add(Weight::Main).sends(SystemsMsg::Add)))])
        } else {
            parts::card("Systemy".into(), Some(add(Weight::Plain).small().sends(SystemsMsg::Add))).child(things("Systemy", (0..self.all.len()).map(|at| self.line(at))))
        };
        let asks = self.one.filter(|_| self.asks).map(|at| {
            let one = &self.all[at];
            let names: Vec<&str> = one.uses.iter().map(|(_, name)| *name).collect();
            let says = if names.is_empty() { "Zniknie też zapisane hasło i lista osób.".into() } else { format!("Przestaną działać: {}. Zniknie też zapisane hasło i lista osób.", names.join(", ")) };
            question(&self.locale, format!("Usunąć „{}”?", one.name), says, "Usuń", true, SystemsMsg::Removed, SystemsMsg::Keep)
        });
        parts::stack([list]).maybe(self.one.map(|at| self.details(at))).maybe(asks).maybe(self.wizard.as_ref().map(|wizard| wizard.view(SystemsMsg::Wizard)))
    }

    fn update(&mut self, message: SystemsMsg, cx: &mut Cx<SystemsMsg>) {
        match message {
            SystemsMsg::Open(at) => self.opens(at),
            SystemsMsg::Close => self.one = None,
            SystemsMsg::See(letter) => {
                self.seen = match letter {
                    'a' => Seen::Access,
                    'm' => Seen::More,
                    _ => Seen::Link,
                }
            }
            SystemsMsg::Form(message) => cx.inside(SystemsMsg::Form, |cx| self.form.update(message, cx)),
            SystemsMsg::Check => {
                self.check = Check::Goes;
                cx.after(ANSWER_MS, SystemsMsg::Checked);
            }
            SystemsMsg::Checked => {
                let Some(at) = self.one else { return };
                self.check = match self.all[at].is {
                    Is::Works(ms) => Check::Good(ms),
                    _ => Check::Bad,
                };
            }
            SystemsMsg::Save => {
                let Some(at) = self.one else { return };
                self.all[at].name = picked(&self.form, "name").unwrap_or_default();
                self.one = None;
                cx.say(Say::good("Zapisano"));
            }
            SystemsMsg::Remove => self.asks = true,
            SystemsMsg::Keep => self.asks = false,
            SystemsMsg::Removed => {
                self.asks = false;
                if let Some(at) = self.one.take() {
                    let gone = self.all.remove(at);
                    cx.say(Say::good(format!("Usunięto „{}”", gone.name)));
                }
            }
            SystemsMsg::Add => self.wizard = Some(Nested::new("wizard", wizard(0, &self.locale))),
            SystemsMsg::Wizard(message) => {
                let Some(wizard) = &mut self.wizard else { return };
                for (name, _) in wizard.update(message, cx, SystemsMsg::Wizard) {
                    if name == "done" {
                        self.all.push(System { name: "Laboratorium (LIS)".into(), soap: true, address: "https://lis.szpital.example/ws", login: "message", is: Is::Works(112), who: vec!["Zespół laboratorium".into()], uses: Vec::new() });
                        cx.say(Say::good("Dodano „Laboratorium (LIS)”").says("Połączenie działa."));
                    }
                    if matches!(name, "done" | "close") {
                        self.wizard = None;
                        return;
                    }
                }
            }
        }
    }
}
