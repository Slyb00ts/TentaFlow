// =============================================================================
// File: tentaflow-view-web/src/drafts/account/me.rs
// Purpose: The first tab: who the person is, the password, the code from a
//          phone and the language.
// =============================================================================

use tentaflow_view::busy;
use tentaflow_view::data::{Field, FieldKind, Tone, Value};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::locale::LANGUAGES;
use tentaflow_view::login::{by_phone, keep_codes, spare_codes};
use tentaflow_view::node::{icon, text, Kind, Node, On, Str};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::{Size, Window};
use tentaflow_view::{Control, Cx, Locale, Say};

use super::{ANSWER_MS, DAY, EMAIL, NAME};

const SHORTEST: usize = 8;
const SECRET: &str = "JBSWY3DPEHPK3PXPJBSWY3DP";
const CODES: [&str; 10] = ["7KQM-2XPD", "R4TN-9HWC", "M8VB-3FJL", "X2SD-6YRK", "P9GH-4NTQ", "W5CL-8BMZ", "H3JR-7KVF", "D6XP-2QSN", "T8FM-5WGH", "L4ZB-9CRD"];

/// What the password is asked for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Then {
    Phone,
    Codes,
    Off,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Open {
    Nothing,
    Languages,
    Password,
    /// How the code from a phone is doing.
    Phone,
    Prove(Then),
    Scan,
    Keep(Then),
}

#[derive(Clone, Debug)]
pub enum MeMsg {
    Open(Open),
    Form(FormMsg),
    Send,
    Sent,
    ByHand(bool),
    /// The codes, as a file or to the clipboard.
    Take(bool),
    Speak(Str),
}

pub struct Me {
    locale: Locale,
    now: i64,
    language: Str,
    open: Open,
    form: Form,
    waits: bool,
    by_hand: bool,
    /// Since when a code is asked for after the password.
    phone: Option<i64>,
    left: usize,
    /// The administrator wants the code from everybody.
    must: bool,
    /// The person signs in on the page of the hospital.
    outside: bool,
}

fn secret(id: &str, label: &str) -> Field {
    Field::new(id, label, FieldKind::Secret).required()
}

impl Me {
    pub fn new(locale: Locale, now: i64, has: &dyn Fn(&str) -> bool) -> Me {
        Me {
            now,
            language: locale.language.into(),
            open: Open::Nothing,
            form: Form::new("none", Vec::new().into(), locale.clone()),
            waits: false,
            by_hand: false,
            phone: (!has("no-phone")).then_some(now - 96 * DAY),
            left: 7,
            must: has("must"),
            outside: has("outside"),
            locale,
        }
    }

    fn opens(&mut self, open: Open, cx: &mut Cx<MeMsg>) {
        let fields = match open {
            Open::Password => vec![secret("now", "Obecne hasło"), secret("new", "Nowe hasło").about("Co najmniej 8 znaków."), secret("again", "Powtórz nowe hasło")],
            Open::Prove(_) => vec![secret("now", "Twoje hasło")],
            Open::Scan => vec![Field::new("code", "Kod z telefonu", FieldKind::Text).required().hint("123456")],
            _ => Vec::new(),
        };
        (self.open, self.waits, self.by_hand) = (open, false, false);
        let first = fields.first().map(|field| field.id.clone());
        self.form = Form::new("form", fields.into(), self.locale.clone());
        if let Some(first) = first {
            cx.focus(self.form.key(&first));
        }
    }

    fn send(&mut self, cx: &mut Cx<MeMsg>) {
        if self.waits {
            return;
        }
        let Some(values) = self.form.read(None, cx) else { return };
        let says = |at: usize| values.get(at).and_then(|(_, value)| value.text()).unwrap_or("");
        let wrong = match self.open {
            Open::Password if says(1).chars().count() < SHORTEST => Some(("new", "Co najmniej 8 znaków")),
            Open::Password if says(1) == says(0) => Some(("new", "To jest Twoje obecne hasło")),
            Open::Password if says(1) != says(2) => Some(("again", "Oba nowe hasła muszą być takie same")),
            Open::Scan if says(0).len() != 6 || says(0).bytes().any(|letter| !letter.is_ascii_digit()) => Some(("code", "Kod ma 6 cyfr")),
            _ => None,
        };
        if let Some((field, why)) = wrong {
            self.form.refuse(field, why.into());
            cx.focus(self.form.key(field));
            return;
        }
        self.waits = true;
        cx.after(ANSWER_MS, MeMsg::Sent);
    }

    fn sent(&mut self, cx: &mut Cx<MeMsg>) {
        match self.open {
            Open::Password => {
                self.opens(Open::Nothing, cx);
                cx.say(Say::good("Hasło zmienione"));
            }
            Open::Prove(Then::Phone) => self.opens(Open::Scan, cx),
            Open::Prove(Then::Codes) => {
                self.left = CODES.len();
                self.opens(Open::Keep(Then::Codes), cx);
            }
            Open::Prove(Then::Off) => {
                self.phone = None;
                self.opens(Open::Nothing, cx);
                cx.say(Say::good("Kod z telefonu wyłączony"));
            }
            Open::Scan => {
                (self.phone, self.left) = (Some(self.now), CODES.len());
                self.opens(Open::Keep(Then::Phone), cx);
            }
            _ => {}
        }
    }

    // ---- view -----------------------------------------------------------------

    fn who(&self) -> Node<MeMsg> {
        let fact = |name: &'static str, says: &'static str| (name.into(), text("", says));
        parts::framed([
            parts::hero(parts::sized(parts::face(NAME), 52), NAME, "Kierownik pracowni, Zakład Radiologii", None),
            parts::beside(300, [
                parts::facts([fact("Nazwa użytkownika", "a.kowalska"), fact("E-mail", EMAIL)]),
                parts::facts([fact("Rola", "Administrator"), fact("Przełożony", "Tomasz Zieliński")]),
            ]),
            text("tv-hint", "Dane konta zmienia administrator."),
        ])
    }

    fn signing_in(&self) -> Node<MeMsg> {
        let tile = |glyph| parts::tile(glyph, Tone::Accent, "");
        let does = |says: &str, open| Button::new(says).small().sends(MeMsg::Open(open));
        let (_, flag, name) = LANGUAGES.iter().find(|(code, ..)| *code == &*self.language).unwrap_or(&LANGUAGES[0]);
        let language = Thing::new("language", tile("globe"), "Język programu", "Zmienia się od razu, tylko u Ciebie")
            .does([Button::new(format!("{flag} {name}")).small().after("chevron-down").sends(MeMsg::Open(Open::Languages)).key("language").attr("aria-haspopup", "menu")]);
        let mut all = Vec::new();
        if self.outside {
            all.push(Thing::new("outside", tile("building"), "Logujesz się kontem szpitala", "Hasło i kod z telefonu zmieniasz tam, gdzie do poczty"));
        } else {
            all.push(Thing::new("password", tile("key"), "Hasło", "Co najmniej 8 znaków").does([does("Zmień", Open::Password)]));
            let phone = Thing::new("phone", tile("mobile"), "Kod z telefonu", "Drugi krok po haśle, z aplikacji w telefonie");
            all.push(match self.phone {
                Some(_) => phone.state(parts::state(Tone::Good, "włączony".into())).opens(MeMsg::Open(Open::Phone)),
                None => phone.state(parts::state(Tone::Plain, "wyłączony".into())).does([does("Włącz", Open::Prove(Then::Phone))]),
            });
        }
        all.push(language);
        parts::card("Logowanie i język".into(), None).child(things("Logowanie i język", all))
    }

    fn languages(&self) -> Node<MeMsg> {
        Node::new(Kind::Overlay, "tv-pop tv-pop--menu")
            .key("languages")
            .leaves(120)
            .attr("anchor", "language")
            .attr("side", "end")
            .attr("role", "menu")
            .attr("aria-label", "Język programu")
            .sends(On::Dismiss, MeMsg::Open(Open::Nothing))
            .all(LANGUAGES.iter().map(|(code, flag, name)| {
                let on = *code == &*self.language;
                parts::item(None, format!("{flag} {name}"), if on { "is-on" } else { "" }).key(*code).maybe(on.then(|| icon("check"))).sends(On::Press, MeMsg::Speak((*code).into()))
            }))
    }

    /// How the code from a phone is doing and what can be done about it.
    fn phone(&self, since: i64) -> Window<MeMsg> {
        let l = &self.locale;
        let line = |key: &'static str, glyph, name: &'static str, says: &'static str, does: &str, then| {
            Thing::new(key, parts::tile(glyph, Tone::Accent, ""), name, says).does([Button::new(does).small().sends(MeMsg::Open(Open::Prove(then)))])
        };
        let mut all = vec![
            line("codes", "key", "Nowe kody zapasowe", "Dotychczasowe przestaną działać", "Utwórz", Then::Codes),
            line("other", "mobile", "Inny telefon", "Kody z obecnego przestaną działać", "Zmień", Then::Phone),
        ];
        if !self.must {
            all.push(line("off", "unlock", "Bez kodu z telefonu", "Do zalogowania wystarczy samo hasło", "Wyłącz", Then::Off));
        }
        Window::new("phone", "Kod z telefonu")
            .icon("mobile")
            .child(parts::facts([
                ("Włączony od".into(), text("", l.when(since, false))),
                ("Kody zapasowe".into(), text("", format!("zostało {} z {}", self.left, CODES.len()))),
            ]))
            .child(parts::part("Co możesz zmienić", "", things("Co możesz zmienić", all)))
            .child(if self.must { parts::note(Tone::Info, "Administrator wymaga kodu z telefonu".into(), "Dlatego nie da się go wyłączyć.".into(), None) } else { text("tv-hint", "Przy każdej z tych zmian zapytamy o hasło.") })
    }

    fn window(&self) -> Option<Node<MeMsg>> {
        let form = || self.form.view(None).map(MeMsg::Form);
        let send = |says: &str, weight| Button::new(says).weight(weight).busy(self.waits).sends(MeMsg::Send);
        let away = || Button::new("Anuluj").weight(Weight::Quiet).sends(MeMsg::Open(Open::Nothing));
        // Where the person is on the way to a new phone.
        let way = |at| busy::steps(&self.locale, ["Hasło", "Telefon", "Kody zapasowe"].map(Str::from), at, |_| None);
        let window = match self.open {
            Open::Nothing | Open::Languages => return None,
            Open::Password => Window::new("password", "Zmień hasło").icon("key").size(Size::Small).child(form()).foot([away(), send("Zmień hasło", Weight::Main)]),
            Open::Phone => self.phone(self.phone?),
            Open::Prove(Then::Phone) => Window::new("prove", "Kod z telefonu").icon("mobile").child(way(0)).child(text("", "Najpierw potwierdź, że to Ty.")).child(form()).foot([away(), send("Dalej", Weight::Main)]),
            Open::Prove(Then::Codes) => Window::new("prove", "Nowe kody zapasowe").icon("key").size(Size::Small).child(text("", "Dotychczasowe kody przestaną działać.")).child(form()).foot([away(), send("Utwórz", Weight::Main)]),
            Open::Prove(Then::Off) => Window::new("prove", "Wyłączyć kod z telefonu?").icon("mobile").size(Size::Small).child(text("", "Do zalogowania wystarczy samo hasło. Kody zapasowe przestaną działać.")).child(form()).foot([away(), send("Wyłącz", Weight::Final)]),
            Open::Scan => Window::new("scan", "Kod z telefonu")
                .icon("mobile")
                .child(way(1))
                .child(by_phone(&self.locale, &format!("otpauth://totp/TentaFlow:a.kowalska?secret={SECRET}&issuer=TentaFlow"), SECRET, self.by_hand, MeMsg::ByHand))
                .child(form())
                .foot([away(), send("Włącz", Weight::Main)]),
            Open::Keep(then) => {
                let codes = CODES.map(Str::from);
                let mut window = Window::new("keep", if then == Then::Phone { "Kod z telefonu" } else { "Nowe kody zapasowe" }).icon("key");
                if then == Then::Phone {
                    window = window.child(way(2));
                }
                window
                    .child(text("", "Każdy wpuści Cię jeden raz, gdy nie masz przy sobie telefonu. Po zamknięciu tego okna już ich nie pokażemy."))
                    .child(spare_codes(&self.locale, &codes, MeMsg::Take(true), MeMsg::Take(false)))
                    .foot([Button::new("Mam je zapisane").weight(Weight::Main).sends(MeMsg::Open(Open::Nothing))])
                    .keeps(true)
            }
        };
        let window = if matches!(self.open, Open::Password | Open::Prove(_) | Open::Scan) { window.enter(MeMsg::Send).keeps(self.form.touched()) } else { window };
        Some(window.node(&self.locale, MeMsg::Open(Open::Nothing)))
    }
}

impl Control for Me {
    type Msg = MeMsg;

    fn view(&self) -> Node<MeMsg> {
        parts::stack([self.who(), self.signing_in()]).maybe((self.open == Open::Languages).then(|| self.languages())).maybe(self.window())
    }

    fn update(&mut self, message: MeMsg, cx: &mut Cx<MeMsg>) {
        match message {
            MeMsg::Open(open) => self.opens(open, cx),
            MeMsg::Form(message) => cx.inside(MeMsg::Form, |cx| self.form.update(message, cx)),
            MeMsg::Send => self.send(cx),
            MeMsg::Sent if self.waits => self.sent(cx),
            MeMsg::Sent => cx.draw = false,
            MeMsg::ByHand(open) => self.by_hand = open,
            MeMsg::Take(as_file) => keep_codes(&self.locale, &CODES.map(Str::from), as_file, cx),
            MeMsg::Speak(code) => {
                self.open = Open::Nothing;
                cx.emit("language", vec![("code".into(), Value::Text(code.clone()))]);
                self.language = code;
            }
        }
    }
}
