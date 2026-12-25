// =============================================================================
// File: tentaflow-view-web/src/drafts/settings/kind.rs
// Purpose: Whether the server is for trying, for tests or for real work. Servers
//          of different kinds do not exchange data, so a change is asked about.
// =============================================================================

use tentaflow_view::data::{Choice, Field, FieldKind, Tone, Value};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::node::text;
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::Window;
use tentaflow_view::{Control, Cx, Locale, Node, Str};

use super::super::picked;
use super::{Kept, Part, HERE};

/// The name, the picture, what it is for, and how one changes `na …`.
const KINDS: [(&str, &str, &str, &str, &str); 3] = [
    ("dev", "Rozwój", "flask", "Do prób. Nic tu nie jest na poważnie.", "rozwój"),
    ("test", "Testy", "check-square", "Do sprawdzania zmian, zanim trafią do ludzi.", "testy"),
    ("prod", "Produkcja", "building", "Prawdziwe dane i prawdziwi pacjenci.", "produkcję"),
];

#[derive(Clone, Debug)]
pub enum KindMsg {
    Form(FormMsg),
    Word(FormMsg),
    Yes,
    No,
}

pub struct Kind {
    locale: Locale,
    kept: Kept,
    /// The question before the change, with the word that has to be typed.
    word: Option<Form>,
}

fn name(id: &str) -> &'static str {
    KINDS.iter().find(|(own, ..)| *own == id).map_or("", |(_, name, ..)| *name)
}

impl Kind {
    pub fn new(locale: Locale, has: &dyn Fn(&str) -> bool) -> Kind {
        let kinds: Vec<Choice> = KINDS.iter().map(|(id, name, glyph, about, _)| Choice::new(id, name, Tone::Plain).icon(glyph).about(about)).collect();
        let fields = vec![
            Field::new("kind", "Do czego jest ten serwer", FieldKind::Choice(kinds.into())).required().about("Serwery wymieniają dane tylko z serwerami tego samego środowiska."),
            Field::new("strict", "Nie paruj z serwerem innego środowiska", FieldKind::Bool).about("Bez tego można je sparować, na przykład żeby pobrać z niego ustawienia. Danych i tak nie wymienią."),
        ];
        let real = !has("asks");
        let form = Form::new("kind", fields.into(), locale.clone()).with("kind", Value::Text(if real { "prod" } else { "test" }.into())).with("strict", Value::Bool(true));
        let mut kind = Kind { kept: Kept::new(form), word: None, locale };
        if !real || has("changed") {
            kind.kept.now = kind.kept.now.with("kind", Value::Text(if real { "test" } else { "prod" }.into()));
            kind.word = has("asks").then(|| kind.asked());
        }
        kind
    }

    fn next(&self) -> Str {
        picked(&self.kept.now, "kind").unwrap_or_default()
    }

    /// Whether the change needs an answer before it is saved.
    pub fn asks(&self) -> bool {
        self.kept.differs("kind")
    }

    fn asked(&self) -> Form {
        let word = (&*self.next() == "prod").then(|| Field::new("word", "Wpisz „PROD”, żeby potwierdzić", FieldKind::Text).required());
        Form::new("word", word.into_iter().collect(), self.locale.clone())
    }

    pub fn ask(&mut self, cx: &mut Cx<KindMsg>) {
        let form = self.asked();
        cx.focus(form.key("word"));
        self.word = Some(form);
    }
}

impl Part for Kind {
    fn state(&self) -> (Tone, Str) {
        (Tone::Plain, name(&self.kept.was("kind").unwrap_or_default()).into())
    }

    fn kept(&self) -> Option<&Kept> {
        Some(&self.kept)
    }

    fn keeps(&mut self) -> Option<&mut Kept> {
        Some(&mut self.kept)
    }
}

impl Control for Kind {
    type Msg = KindMsg;

    fn view(&self) -> Node<KindMsg> {
        let asks = self.word.as_ref().map(|word| {
            let next = self.next();
            let to = KINDS.iter().find(|(own, ..)| *own == &*next).map_or("", |(.., to)| *to);
            let line = |key: &'static str, glyph, title: &'static str, says: &'static str| Thing::new(key, parts::tile(glyph, Tone::Warn, ""), title, says);
            let real = &*next == "prod";
            Window::new("kind", format!("Zmienić {HERE} na {to}?"))
                .icon("layers")
                .child(text("", "Od razu po zmianie:"))
                .child(things("Co się stanie", [
                    line("sync", "refresh", "Koniec wymiany danych", "Dotychczasowe serwery przestaną dostawać dane z tego i odwrotnie"),
                    line("pair", "link", "Potrzebne nowe parowanie", "Z serwerami nowego środowiska trzeba go sparować od nowa"),
                    line("models", "model", "Inne modele", "Modele z serwerów starego środowiska przestaną być dostępne"),
                ]))
                .maybe(real.then(|| word.view(None).map(KindMsg::Word)))
                .foot([Button::new("Anuluj").weight(Weight::Quiet).sends(KindMsg::No), Button::new(format!("Zmień na {to}")).weight(Weight::Final).sends(KindMsg::Yes)])
                .enter(KindMsg::Yes)
                .node(&self.locale, KindMsg::No)
        });
        parts::stack([parts::framed([self.kept.view(&["kind", "strict"], KindMsg::Form)])]).maybe(asks)
    }

    fn update(&mut self, message: KindMsg, cx: &mut Cx<KindMsg>) {
        match message {
            KindMsg::Form(message) => cx.inside(KindMsg::Form, |cx| self.kept.now.update(message, cx)),
            KindMsg::Word(message) => {
                if let Some(word) = &mut self.word {
                    cx.inside(KindMsg::Word, |cx| word.update(message, cx));
                }
            }
            KindMsg::Yes => {
                let Some(word) = &mut self.word else { return };
                let Some(values) = word.read(None, cx) else { return };
                if values.first().is_some_and(|(_, value)| value.text() != Some("PROD")) {
                    return word.refuse("word", "Wpisz dokładnie: PROD".into());
                }
                self.word = None;
                cx.emit("save", Vec::new());
            }
            KindMsg::No => self.word = None,
        }
    }
}
