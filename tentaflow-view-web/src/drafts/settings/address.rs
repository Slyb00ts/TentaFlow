// =============================================================================
// File: tentaflow-view-web/src/drafts/settings/address.rs
// Purpose: The address people open the program at, and the certificate that
//          their browsers check there.
// =============================================================================

use tentaflow_view::data::{Field, FieldKind, Tone, Value, Wants};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::node::{boxed, text};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::windows::{question, Window};
use tentaflow_view::{Control, Cx, Effect, Locale, Node, Say, Str};

use super::{Kept, Part, ANSWER_MS, DAY, HERE};

const NAME: &str = "tentaflow.szpital.example";
const PRINT: &str = "7C:1F:9A:52:E0:4B:88:D3:16:AF:2E:90:5B:C7:61:3D:F4:08:AA:9E:47:B2:6C:15:D8:73:E9:20:5F:BC:34:81";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Is {
    /// Made by the program; no browser knows who signed it.
    Made,
    Own,
    /// The files on the disk are of no use; the program made one for now.
    Broken,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Open {
    Nothing,
    Give,
    Back,
}

#[derive(Clone, Debug)]
pub enum AddressMsg {
    Form(FormMsg),
    Files(FormMsg),
    More,
    Print,
    Give,
    Send,
    Sent,
    Back,
    Return,
    Close,
}

pub struct Address {
    locale: Locale,
    now: i64,
    kept: Kept,
    is: Is,
    until: i64,
    /// A name of the server that the certificate does not have.
    lacks: Option<&'static str>,
    more: bool,
    open: Open,
    files: Form,
    busy: bool,
    refused: bool,
}

fn files(locale: Locale) -> Form {
    let fields = vec![
        Field::new("cert", "Certyfikat", FieldKind::File(Wants::ends(&["pem", "crt"]))).required().about("Najlepiej razem z certyfikatami wystawców."),
        Field::new("key", "Klucz prywatny", FieldKind::File(Wants::ends(&["pem", "key"]))).required().about("Bez hasła. Zostaje na tym serwerze i nigdzie go nie widać."),
    ];
    Form::new("files", fields.into(), locale)
}

impl Address {
    pub fn new(locale: Locale, now: i64, has: &dyn Fn(&str) -> bool) -> Address {
        let address = Field::new("address", "Adres programu", FieldKind::Text).required().about("Używają go linki w wiadomościach, logowanie do Microsoft i Google oraz systemy, które nam odpowiadają.");
        let form = Form::new("address", vec![address].into(), locale.clone()).with("address", Value::Text(format!("https://{NAME}").into()));
        let refused = has("refused");
        let filled = files(locale.clone()).with("cert", Value::Text("szpital-2027.pem".into())).with("key", Value::Text("szpital-2027.key".into()));
        Address {
            kept: Kept::new(form),
            is: if has("made") { Is::Made } else if has("broken") { Is::Broken } else { Is::Own },
            until: now + if has("ends") { 12 } else { 79 } * DAY,
            lacks: has("lacks").then_some("s3.szpital.example"),
            more: has("more"),
            open: if has("give") || refused { Open::Give } else if has("back") { Open::Back } else { Open::Nothing },
            files: if refused { filled } else { files(locale.clone()) },
            busy: false,
            refused,
            now,
            locale,
        }
    }

    fn ends(&self) -> bool {
        self.until - self.now < 30 * DAY
    }

    fn certificate(&self) -> Node<AddressMsg> {
        let l = &self.locale;
        let own = self.is == Is::Own;
        let until = l.when(self.until, false);
        let state = match self.is {
            Is::Own if self.ends() => parts::state(Tone::Warn, format!("jeszcze {}", l.count_of("dzień|dni|dni", ((self.until - self.now) / DAY) as usize)).into()),
            Is::Own if self.lacks.is_some() => parts::state(Tone::Warn, "bez jednej nazwy".into()),
            Is::Own => parts::state(Tone::Good, "działa".into()),
            Is::Made => parts::state(Tone::Warn, "przeglądarki ostrzegają".into()),
            Is::Broken => parts::state(Tone::Bad, "nie działa".into()),
        };
        let note = match self.is {
            Is::Broken => Some(parts::note(Tone::Bad, "Zapisanego certyfikatu nie da się odczytać".into(), "Program używa tymczasowego, zmieni się on po każdym uruchomieniu. Wgraj certyfikat jeszcze raz.".into(), None)),
            Is::Made => Some(parts::note(Tone::Info, "Ten certyfikat program zrobił sam".into(), "Przeglądarka ostrzega przy pierwszym wejściu. Wgraj certyfikat szpitala, a ostrzeżenie zniknie.".into(), None)),
            Is::Own if self.ends() => Some(parts::note(Tone::Warn, format!("Traci ważność {until}").into(), "Potem przeglądarki zaczną ostrzegać. Poproś wystawcę o nowy i wgraj go tutaj.".into(), None)),
            Is::Own => self.lacks.map(|name| parts::note(Tone::Warn, format!("Nie obejmuje nazwy {name}").into(), "Kto wejdzie pod tą nazwą, zobaczy ostrzeżenie. Poproś wystawcę o jej dodanie.".into(), None)),
        };
        let fact = |name: &'static str, says: String| (Str::from(name), text("", says));
        let mut facts = vec![
            fact("Wystawiony dla", if self.lacks.is_some() { NAME.into() } else { format!("{NAME}, s3.szpital.example") }),
            fact("Wystawca", if own { "Szpitalny Urząd Certyfikacji".into() } else { "TentaFlow, ten serwer".into() }),
            fact("Ważny do", until),
            fact("Używają go", "konsola i API, magazyn „Obrazy”, magazyn „Kopie”".into()),
        ];
        if self.more {
            facts.extend([
                fact("Własny certyfikat ma", "magazyn „Archiwum”".into()),
                fact("Ważny od", l.when(self.now - 286 * DAY, false)),
                (
                    "Odcisk SHA-256".into(),
                    boxed("tv-line").child(text("tv-mono", PRINT)).child(Button::new("Kopiuj odcisk").icon("copy").bare().small().weight(Weight::Quiet).sends(AddressMsg::Print)),
                ),
            ]);
        }
        let weight = if own && !self.ends() { Weight::Plain } else { Weight::Main };
        parts::card(format!("Certyfikat serwera {HERE}").into(), Some(state)).maybe(note).child(parts::facts(facts)).child(
            parts::line([Button::new("Wgraj nowy").icon("upload").weight(weight).sends(AddressMsg::Give), Button::new(if self.more { "Mniej" } else { "Więcej szczegółów" }).weight(Weight::Quiet).sends(AddressMsg::More)])
                .maybe(own.then(|| boxed("tv-space")))
                .maybe(own.then(|| Button::new("Wróć do automatycznego").weight(Weight::Quiet).sends(AddressMsg::Back))),
        )
    }

    fn window(&self) -> Option<Node<AddressMsg>> {
        match self.open {
            Open::Nothing => None,
            Open::Give => {
                let window = Window::new("give", "Wgraj certyfikat")
                    .icon("shield")
                    .maybe(self.refused.then(|| parts::note(Tone::Bad, "Klucz prywatny nie pasuje do certyfikatu".into(), "Wybierz klucz, dla którego wystawiono ten certyfikat. Nadal działa dotychczasowy.".into(), None)))
                    .child(self.files.view(None).map(AddressMsg::Files))
                    .child(text("tv-hint", "Zacznie działać od razu, w konsoli i we wszystkich magazynach na tym serwerze, bez ponownego uruchamiania."))
                    .foot([Button::new("Anuluj").weight(Weight::Quiet).sends(AddressMsg::Close), Button::new("Użyj tego certyfikatu").weight(Weight::Main).busy(self.busy).sends(AddressMsg::Send)])
                    .keeps(self.files.touched());
                Some(window.node(&self.locale, AddressMsg::Close))
            }
            Open::Back => {
                let says = format!("Program zrobi własny certyfikat. Do {} nikt nie wejdzie po nazwie {NAME}, bo przeglądarka nie pozwoli pominąć ostrzeżenia. Wchodźcie wtedy po adresie https://10.20.4.11. Kopia wgranych plików zostanie na serwerze.", self.locale.when(self.now + 180 * DAY, false));
                Some(question(&self.locale, "Wrócić do certyfikatu automatycznego?", says, "Wróć do automatycznego", true, AddressMsg::Return, AddressMsg::Close))
            }
        }
    }
}

impl Part for Address {
    fn state(&self) -> (Tone, Str) {
        match self.is {
            Is::Broken => (Tone::Bad, "certyfikat nie działa".into()),
            Is::Made => (Tone::Warn, "certyfikat automatyczny".into()),
            Is::Own if self.lacks.is_some() => (Tone::Warn, "certyfikat bez jednej nazwy".into()),
            Is::Own => (if self.ends() { Tone::Warn } else { Tone::Plain }, format!("certyfikat do {}", self.locale.when(self.until, false)).into()),
        }
    }

    fn kept(&self) -> Option<&Kept> {
        Some(&self.kept)
    }

    fn keeps(&mut self) -> Option<&mut Kept> {
        Some(&mut self.kept)
    }

    fn also(&self) -> &'static [&'static str] {
        &["Certyfikat (TLS, https)"]
    }
}

impl Control for Address {
    type Msg = AddressMsg;

    fn view(&self) -> Node<AddressMsg> {
        parts::stack([parts::framed([self.kept.view(&["address"], AddressMsg::Form)]), self.certificate()]).maybe(self.window())
    }

    fn update(&mut self, message: AddressMsg, cx: &mut Cx<AddressMsg>) {
        match message {
            AddressMsg::Form(message) => cx.inside(AddressMsg::Form, |cx| self.kept.now.update(message, cx)),
            AddressMsg::Files(message) => {
                self.refused = false;
                cx.inside(AddressMsg::Files, |cx| self.files.update(message, cx));
            }
            AddressMsg::More => self.more = !self.more,
            AddressMsg::Print => {
                cx.effects.push(Effect::Copy(PRINT.into()));
                cx.say(Say::good("Skopiowano odcisk"));
            }
            AddressMsg::Give => {
                self.files = files(self.locale.clone());
                self.refused = false;
                self.open = Open::Give;
            }
            AddressMsg::Send => {
                if self.files.read(None, cx).is_some() {
                    self.busy = true;
                    cx.after(ANSWER_MS, AddressMsg::Sent);
                }
            }
            AddressMsg::Sent => {
                (self.busy, self.is, self.lacks, self.until, self.open) = (false, Is::Own, None, self.now + 395 * DAY, Open::Nothing);
                cx.say(Say::good("Nowy certyfikat już działa").says("Zamknij przeglądarkę i otwórz ją ponownie, żeby go użyła."));
            }
            AddressMsg::Back => self.open = Open::Back,
            AddressMsg::Return => {
                (self.is, self.lacks, self.open) = (Is::Made, None, Open::Nothing);
                cx.say(Say::good("Działa certyfikat automatyczny"));
            }
            AddressMsg::Close => self.open = Open::Nothing,
        }
    }
}
