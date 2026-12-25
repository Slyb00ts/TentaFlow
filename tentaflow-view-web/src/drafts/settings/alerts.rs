// =============================================================================
// File: tentaflow-view-web/src/drafts/settings/alerts.rs
// Purpose: Who is told when something breaks, the mail server that carries it,
//          and what happened lately.
// =============================================================================

use tentaflow_view::data::{Field, FieldKind, Tone, Value, Wants};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::Window;
use tentaflow_view::{Control, Cx, Locale, Node, Say, Str};

use super::super::picked;
use super::signin::choices;
use super::{on, Kept, Part, ANSWER_MS, MINUTE};

const ABOUT: [(&str, &str, &str); 5] = [
    ("services", "Usługi i modele", "Usługa przestała działać albo odpowiada za wolno."),
    ("nodes", "Serwery", "Serwer jest wyłączony albo jego certyfikat traci ważność."),
    ("storage", "Miejsce na dane", "Dysk się zapełnia albo magazyn danych nie działa."),
    ("flows", "Przepływy i procesy", "Przepływ skończył się błędem, proces stanął albo zadanie nie ruszyło."),
    ("security", "Bezpieczeństwo", "Ktoś zgaduje hasła albo przybył nowy administrator."),
];
const MAIL: [&str; 7] = ["host", "protection", "port", "from", "login", "password", "flows"];
const TONGUES: [(&str, &str); 5] = [("pl", "polski"), ("en", "angielski"), ("de", "niemiecki"), ("fr", "francuski"), ("es", "hiszpański")];

#[derive(Clone)]
struct Told {
    address: Str,
    about: Vec<&'static str>,
    tongue: Str,
}

#[derive(Clone, Debug)]
pub enum AlertsMsg {
    Mail(FormMsg),
    Begin,
    More,
    Add,
    One(usize),
    Person(FormMsg),
    Save,
    Remove,
    Undo(usize),
    Try,
    Tried,
    Close,
}

pub struct Alerts {
    locale: Locale,
    now: i64,
    kept: Kept,
    /// There is a mail server, or the person began to write one.
    mail: bool,
    more: bool,
    all: Vec<Told>,
    gone: Option<Told>,
    /// The window of one of them; past the end is a new one.
    open: Option<usize>,
    person: Form,
    tries: bool,
    trouble: bool,
}

impl Alerts {
    pub fn new(locale: Locale, now: i64, has: &dyn Fn(&str) -> bool) -> Alerts {
        let empty = has("empty");
        let fields = vec![
            Field::new("host", "Serwer poczty", FieldKind::Text).required().hint("poczta.szpital.example"),
            Field::new("protection", "Szyfrowanie", choices(&[("start", "STARTTLS"), ("tls", "TLS"), ("none", "Brak")])).required().about("STARTTLS zwykle na porcie 587, TLS na 465."),
            Field::new("port", "Port", FieldKind::Number { decimals: 0, unit: "".into() }).required().range(1.0, 65535.0),
            Field::new("from", "Nadawca", FieldKind::Text).required().about("Z tego adresu przyjdą wiadomości.").hint("tentaflow@szpital.example"),
            Field::new("login", "Login", FieldKind::Text).about("Zostaw puste, jeśli serwer nie wymaga logowania."),
            Field::new("password", "Hasło", FieldKind::Secret).hint(if empty { "" } else { "zapisane, wpisz tylko nowe" }),
            Field::new("flows", "Dokąd mogą pisać przepływy i procesy", FieldKind::Tags).about("Domeny adresów. Gwiazdka oznacza każdy adres. Puste: nie wyślą nic.").hint("szpital.example"),
            Field::new("authority", "Urząd certyfikatów", FieldKind::File(Wants::ends(&["pem", "crt"]))).about("Potrzebny tylko wtedy, gdy certyfikat serwera poczty wydał szpital."),
        ];
        let form = Form::new("mail", fields.into(), locale.clone()).with("protection", Value::Text("start".into())).with("port", Value::Number(587.0));
        let form = if empty {
            form
        } else {
            [("host", "poczta.szpital.example"), ("from", "tentaflow@szpital.example"), ("login", "tentaflow")].into_iter().fold(form, |form, (id, value)| form.with(id, Value::Text(value.into()))).with("flows", Value::Many(vec!["szpital.example".into(), "przychodnia.example".into()].into()))
        };
        let told = |address: &str, about: &[&'static str]| Told { address: address.into(), about: about.to_vec(), tongue: "pl".into() };
        let every: Vec<&'static str> = ABOUT.iter().map(|(id, ..)| *id).collect();
        let all = if empty { Vec::new() } else { vec![told("anna.kowalska@szpital.example", &every), told("dyzur.it@szpital.example", &["services", "nodes", "storage"]), told("https://siem.szpital.example/tentaflow", &["security"])] };
        let mut alerts = Alerts { kept: Kept::new(form), mail: !empty, more: false, all, gone: None, open: None, person: Form::new("person", Vec::new().into(), locale.clone()), tries: false, trouble: has("trouble"), now, locale };
        if has("add") {
            alerts.opens(alerts.all.len());
        } else if has("one") {
            alerts.opens(1);
        }
        alerts
    }

    fn opens(&mut self, at: usize) {
        let own = self.all.get(at).cloned().unwrap_or(Told { address: "".into(), about: ABOUT.iter().map(|(id, ..)| *id).collect(), tongue: "pl".into() });
        let mut fields = vec![Field::new("address", "Adres", FieldKind::Text).required().about("E-mail osoby albo adres https programu, który ma przyjmować powiadomienia.").hint("anna@szpital.example")];
        fields.extend(ABOUT.iter().map(|(id, name, about)| Field::new(id, name, FieldKind::Bool).about(about)));
        fields.push(Field::new("tongue", "Język wiadomości", choices(&TONGUES)).required());
        let form = Form::new("person", fields.into(), self.locale.clone()).with("address", Value::Text(own.address.clone())).with("tongue", Value::Text(own.tongue.clone()));
        self.person = own.about.iter().fold(form, |form, id| form.with(id, Value::Bool(true)));
        self.open = Some(at);
        self.tries = false;
    }

    fn window(&self) -> Option<Node<AlertsMsg>> {
        let at = self.open?;
        let new = at >= self.all.len();
        let only = |ids: &[&str]| self.person.view(Some(&ids.iter().map(|id| Str::from(*id)).collect::<Vec<_>>())).map(AlertsMsg::Person);
        let about: Vec<&str> = ABOUT.iter().map(|(id, ..)| *id).collect();
        let window = Window::new("told", if new { "Dodaj odbiorcę" } else { "Kto dostaje powiadomienia" })
            .icon("bell")
            .child(only(&["address"]))
            .child(parts::part("O czym ma wiedzieć", "Drugi e-mail przyjdzie, gdy wszystko wróci do normy.", only(&about)))
            .child(only(&["tongue"]))
            .foot([
                if new { Button::new("Anuluj").weight(Weight::Quiet).sends(AlertsMsg::Close) } else { Button::new("Usuń").icon("trash").weight(Weight::Quiet).sends(AlertsMsg::Remove) },
                tentaflow_view::node::boxed("tv-space"),
                Button::new("Wyślij próbną").busy(self.tries).sends(AlertsMsg::Try),
                Button::new(if new { "Dodaj" } else { "Zapisz" }).weight(Weight::Main).sends(AlertsMsg::Save),
            ])
            .keeps(self.person.touched());
        Some(window.node(&self.locale, AlertsMsg::Close))
    }

    fn people(&self) -> Node<AlertsMsg> {
        let add = Button::new("Dodaj odbiorcę").icon("plus").small().sends(AlertsMsg::Add);
        if self.all.is_empty() {
            return parts::card("Kto dostaje powiadomienia".into(), None).child(parts::nothing("bell", "Nikt jeszcze nie dostaje powiadomień".into(), "Gdy coś przestanie działać albo ktoś będzie próbował się włamać, nikt się nie dowie.".into(), Some(Button::new("Dodaj odbiorcę").icon("plus").weight(Weight::Main).sends(AlertsMsg::Add))));
        }
        parts::card("Kto dostaje powiadomienia".into(), Some(add)).child(things(
            "Kto dostaje powiadomienia",
            self.all.iter().enumerate().map(|(at, one)| {
                let web = one.address.starts_with("https");
                let about = if one.about.len() == ABOUT.len() { "O wszystkim".into() } else { ABOUT.iter().filter(|(id, ..)| one.about.contains(id)).map(|(_, name, _)| *name).collect::<Vec<_>>().join(", ") };
                Thing::new(one.address.clone(), if web { parts::tile("globe", Tone::Data(2), "") } else { parts::tile("mail", Tone::Data(1), "") }, one.address.clone(), about).opens(AlertsMsg::One(at))
            }),
        ))
    }

    fn server(&self) -> Node<AlertsMsg> {
        if !self.mail {
            return parts::card("Serwer poczty".into(), None).child(parts::nothing("mail", "Poczta nie jest ustawiona".into(), "Bez niej nie wyjdzie żadna wiadomość, także z przepływów.".into(), Some(Button::new("Ustaw serwer poczty").sends(AlertsMsg::Begin))));
        }
        let state = (!self.trouble && self.kept.was("host").is_some()).then(|| parts::state(Tone::Good, "działa".into())).or_else(|| self.trouble.then(|| parts::state(Tone::Bad, "nie przyjmuje hasła".into())));
        parts::card("Serwer poczty".into(), state)
            .child(self.kept.view(&MAIL, AlertsMsg::Mail))
            .child(parts::fold("Certyfikat szpitala".into(), "".into(), self.more, AlertsMsg::More, self.kept.view(&["authority"], AlertsMsg::Mail)))
    }

    fn lately(&self) -> Node<AlertsMsg> {
        let l = &self.locale;
        let time = |ago: i64| l.when(self.now - ago * MINUTE, true);
        let line = |key: &'static str, glyph, tone, name: &'static str, says: String, state: Node<AlertsMsg>| Thing::new(key, parts::tile(glyph, tone, ""), name, says).state(state);
        let over = || parts::state(Tone::Good, "już dobrze".into());
        let mut all = vec![
            line("voice", "services", Tone::Warn, "Usługa „Transkrypcja” nie odpowiadała", format!("{}, 7 minut. Wysłano: 2 odbiorców", time(96)), over()),
            line("word", "shield", Tone::Bad, "Ktoś zgadywał hasło do konta j.nowak", format!("{}, 14 prób z 10.20.31.7. Wysłano: 2 odbiorców", time(1500)), over()),
        ];
        if self.trouble {
            all.insert(0, line("disk", "database", Tone::Bad, "Dysk szpital-02 zapełniony w 91%", format!("Od {}. Nie wysłano: zły login albo hasło do poczty", time(18)), parts::state(Tone::Bad, "trwa".into())));
        }
        parts::card("Ostatnio".into(), None).child(things("Ostatnio", all))
    }
}

impl Part for Alerts {
    fn state(&self) -> (Tone, Str) {
        match (self.all.len(), self.kept.was("host").is_some()) {
            (0, _) => (Tone::Warn, "nikt ich nie dostaje".into()),
            (_, false) => (Tone::Warn, "poczta nie jest ustawiona".into()),
            _ if self.trouble => (Tone::Bad, "wiadomości nie wychodzą".into()),
            (many, _) => (Tone::Plain, self.locale.count_of("odbiorca|odbiorców|odbiorców", many).into()),
        }
    }

    fn kept(&self) -> Option<&Kept> {
        Some(&self.kept)
    }

    fn keeps(&mut self) -> Option<&mut Kept> {
        Some(&mut self.kept)
    }

    fn fields(&self) -> Vec<Str> {
        if self.mail { MAIL.iter().chain(&["authority"]).map(|id| Str::from(*id)).collect() } else { Vec::new() }
    }

    fn also(&self) -> &'static [&'static str] {
        &["Kto dostaje powiadomienia"]
    }

    fn saved(&mut self, _changed: &[Str], _cx: &mut Cx<AlertsMsg>) {
        self.trouble = false;
    }
}

impl Control for Alerts {
    type Msg = AlertsMsg;

    fn view(&self) -> Node<AlertsMsg> {
        let quiet = self.all.is_empty() && !self.mail;
        parts::stack([self.people(), self.server()].into_iter().chain((!quiet).then(|| self.lately()))).maybe(self.window())
    }

    fn update(&mut self, message: AlertsMsg, cx: &mut Cx<AlertsMsg>) {
        match message {
            AlertsMsg::Mail(message) => cx.inside(AlertsMsg::Mail, |cx| self.kept.now.update(message, cx)),
            AlertsMsg::Begin => {
                self.mail = true;
                cx.focus(self.kept.now.key("host"));
            }
            AlertsMsg::More => self.more = !self.more,
            AlertsMsg::Add => self.opens(self.all.len()),
            AlertsMsg::One(at) => self.opens(at),
            AlertsMsg::Person(message) => cx.inside(AlertsMsg::Person, |cx| self.person.update(message, cx)),
            AlertsMsg::Save => {
                let (Some(at), Some(_)) = (self.open, self.person.read(None, cx)) else { return };
                let one = Told {
                    address: picked(&self.person, "address").unwrap_or_default(),
                    about: ABOUT.iter().map(|(id, ..)| *id).filter(|id| on(&self.person, id)).collect(),
                    tongue: picked(&self.person, "tongue").unwrap_or_default(),
                };
                if one.about.is_empty() {
                    return cx.say(Say::bad("Zaznacz przynajmniej jedną rzecz"));
                }
                match self.all.get_mut(at) {
                    Some(own) => *own = one,
                    None => self.all.push(one),
                }
                self.open = None;
                cx.say(Say::good("Zapisano"));
            }
            AlertsMsg::Remove => {
                let Some(at) = self.open.take().filter(|at| *at < self.all.len()) else { return };
                let gone = self.all.remove(at);
                cx.say(Say::good(format!("{} nie dostanie już powiadomień", gone.address)).does("Cofnij", AlertsMsg::Undo(at)));
                self.gone = Some(gone);
            }
            AlertsMsg::Undo(at) => {
                if let Some(gone) = self.gone.take() {
                    self.all.insert(at.min(self.all.len()), gone);
                }
            }
            AlertsMsg::Try => {
                if self.person.read(Some(&["address".into()]), cx).is_some() {
                    self.tries = true;
                    cx.after(ANSWER_MS, AlertsMsg::Tried);
                }
            }
            AlertsMsg::Tried => {
                self.tries = false;
                cx.say(if self.kept.was("host").is_none() { Say::bad("Próbna wiadomość nie wyszła").says("Serwer poczty nie jest ustawiony.") } else { Say::good("Próbna wiadomość wysłana") });
            }
            AlertsMsg::Close => self.open = None,
        }
    }
}
