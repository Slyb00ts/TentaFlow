// =============================================================================
// File: tentaflow-view-web/src/drafts/settings/signin.rs
// Purpose: How long one stays signed in, and who needs the code from the phone.
// =============================================================================

use tentaflow_view::data::{Choice, Field, FieldKind, Tone, Value};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::parts::{self, Button};
use tentaflow_view::settings::{line, lines};
use tentaflow_view::{Control, Cx, Locale, Node, Str};

use super::super::picked;
use super::{Kept, Part};

const PEOPLE: usize = 62;
const WITH_PHONE: usize = 14;
const ADMINS: usize = 3;

#[derive(Clone, Debug)]
pub enum SigninMsg {
    Form(FormMsg),
    People,
}

pub struct Signin {
    locale: Locale,
    kept: Kept,
}

pub fn choices(all: &[(&str, &str)]) -> FieldKind {
    FieldKind::Choice(all.iter().map(|(id, name)| Choice::new(id, name, Tone::Plain)).collect())
}

impl Signin {
    pub fn new(locale: Locale, has: &dyn Fn(&str) -> bool) -> Signin {
        let who = [
            Choice::new("optional", "Kto chce", Tone::Plain).icon("user").about("Każdy może go włączyć w „Moje konto”."),
            Choice::new("admins", "Administratorzy", Tone::Plain).icon("shield").about("Pozostali nadal mogą, ale nie muszą."),
            Choice::new("everyone", "Wszyscy", Tone::Plain).icon("users").about("Bez kodu nikt nie wejdzie."),
        ];
        let fields = vec![
            Field::new("idle", "Wyloguj po bezczynności", choices(&[("0", "Nigdy"), ("15", "Po 15 minutach"), ("30", "Po 30 minutach"), ("60", "Po godzinie"), ("240", "Po 4 godzinach")])).required().about("Rozmowa głosowa, spotkanie i czekanie na odpowiedź modelu nie liczą się jako bezczynność."),
            Field::new("longest", "Zaloguj ponownie najpóźniej", choices(&[("8", "Po 8 godzinach"), ("12", "Po 12 godzinach"), ("24", "Po dobie"), ("72", "Po 3 dniach"), ("168", "Po tygodniu")])).required().about("Także wtedy, gdy ktoś cały czas pracuje."),
            Field::new("code", "Kto musi go podawać", FieldKind::Choice(who.into())).required().about("Kto nie dodał jeszcze telefonu, zrobi to przy następnym logowaniu."),
        ];
        let form = [("idle", "30"), ("longest", "24"), ("code", "admins")].into_iter().fold(Form::new("signin", fields.into(), locale.clone()), |form, (id, value)| form.with(id, Value::Text(value.into())));
        let mut kept = Kept::new(form);
        if has("changed") {
            kept.now = kept.now.with("idle", Value::Text("15".into())).with("code", Value::Text("everyone".into()));
        }
        Signin { locale, kept }
    }
}

impl Part for Signin {
    fn state(&self) -> (Tone, Str) {
        let idle = self.kept.was("idle").unwrap_or_default();
        let says = match &*idle {
            "0" => return (Tone::Warn, "nie wylogowuje samo".into()),
            "60" => "po godzinie bezczynności".into(),
            "240" => "po 4 godzinach bezczynności".into(),
            minutes => format!("po {minutes} min bezczynności").into(),
        };
        (Tone::Plain, says)
    }

    fn kept(&self) -> Option<&Kept> {
        Some(&self.kept)
    }

    fn keeps(&mut self) -> Option<&mut Kept> {
        Some(&mut self.kept)
    }
}

impl Control for Signin {
    type Msg = SigninMsg;

    fn view(&self) -> Node<SigninMsg> {
        let code = picked(&self.kept.now, "code").unwrap_or_default();
        let without = match &*code {
            "everyone" => PEOPLE - WITH_PHONE,
            "admins" => ADMINS - 2,
            _ => 0,
        };
        let who = self.locale.count_of("osoba doda|osoby dodadzą|osób doda", without);
        let next = (self.kept.differs("code") && without > 0).then(|| parts::note(Tone::Info, format!("{who} telefon przy następnym logowaniu").into(), "Teraz nikt nie zostanie wylogowany. Kto loguje się przez Microsoft albo Google, podaje kod u nich.".into(), None));
        parts::stack([
            parts::card("Jak długo jest się zalogowanym".into(), None).child(self.kept.view(&["idle", "longest"], SigninMsg::Form)),
            parts::card("Kod z telefonu po haśle".into(), None)
                .child(self.kept.view(&["code"], SigninMsg::Form))
                .maybe(next)
                .child(lines([line("Kto ma już dodany telefon", format!("{WITH_PHONE} z {PEOPLE} osób, w tym 2 z {ADMINS} administratorów"), Button::new("Zobacz osoby").after("chevron-right").sends(SigninMsg::People))])),
        ])
    }

    fn update(&mut self, message: SigninMsg, cx: &mut Cx<SigninMsg>) {
        match message {
            SigninMsg::Form(message) => cx.inside(SigninMsg::Form, |cx| self.kept.now.update(message, cx)),
            SigninMsg::People => cx.emit("go", vec![("id".into(), Value::Text("users".into()))]),
        }
    }
}
