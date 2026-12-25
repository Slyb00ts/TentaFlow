// =============================================================================
// File: tentaflow-view-web/src/drafts/settings/models.rs
// Purpose: The keys models are fetched with, and where the ones for cameras come
//          from. A key is checked before it is kept.
// =============================================================================

use tentaflow_view::data::{Field, FieldKind, Tone, Value};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::node::boxed;
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::{Size, Window};
use tentaflow_view::{Control, Cx, Locale, Node, Say, Str};

use super::{Kept, Part, ANSWER_MS, DAY};

struct Key {
    id: &'static str,
    name: &'static str,
    tone: Tone,
    about: &'static str,
    from: &'static str,
    /// Whose it is and since when, once there is one.
    has: Option<(&'static str, i64)>,
}

#[derive(Clone, Debug)]
pub enum ModelsMsg {
    Form(FormMsg),
    Open(usize),
    Word(FormMsg),
    Page,
    Send,
    Sent,
    Remove,
    Close,
}

pub struct Models {
    locale: Locale,
    now: i64,
    keys: [Key; 2],
    kept: Kept,
    open: Option<usize>,
    word: Form,
    busy: bool,
}

fn word(locale: &Locale) -> Form {
    Form::new("word", vec![Field::new("key", "Klucz", FieldKind::Secret).required().about("Zapisujemy go zaszyfrowany. Nikt go już nie odczyta.")].into(), locale.clone())
}

impl Models {
    pub fn new(locale: Locale, now: i64, has: &dyn Fn(&str) -> bool) -> Models {
        let keys = [
            Key { id: "hf", name: "Hugging Face", tone: Tone::Data(3), about: "Potrzebny do modeli, na które trzeba tam wyrazić zgodę.", from: "huggingface.co", has: Some(("szpital-ai", now - 44 * DAY)) },
            Key { id: "ngc", name: "NVIDIA NGC", tone: Tone::Data(2), about: "Potrzebny do gotowych kontenerów NVIDIA NIM.", from: "build.nvidia.com", has: None },
        ];
        let fields = vec![
            Field::new("own", "Pobieraj z własnego serwera", FieldKind::Bool).about("Gdy ten serwer nie ma wyjścia do internetu. Bez tego bierzemy je z serwerów TentaFlow."),
            Field::new("where", "Adres", FieldKind::Text).required().hint("https://modele.szpital.example"),
            Field::new("key", "Klucz", FieldKind::Secret).about("Zostaw puste, jeśli serwer go nie wymaga."),
        ];
        let kept = Kept::new(Form::new("cameras", fields.into(), locale.clone()).with("own", Value::Bool(has("own"))).with("where", Value::Text(if has("own") { "https://modele.szpital.example" } else { "" }.into())));
        let open = if has("add") { Some(1) } else if has("one") { Some(0) } else { None };
        Models { word: word(&locale), keys, kept, open, busy: false, now, locale }
    }
}

impl Part for Models {
    fn state(&self) -> (Tone, Str) {
        let names: Vec<&str> = self.keys.iter().filter(|key| key.has.is_some()).map(|key| key.name).collect();
        (Tone::Plain, if names.is_empty() { "bez kluczy".into() } else { names.join(", ").into() })
    }

    fn kept(&self) -> Option<&Kept> {
        Some(&self.kept)
    }

    fn keeps(&mut self) -> Option<&mut Kept> {
        Some(&mut self.kept)
    }

    fn fields(&self) -> Vec<Str> {
        if self.kept.on("own") { vec!["own".into(), "where".into(), "key".into()] } else { vec!["own".into()] }
    }

    fn also(&self) -> &'static [&'static str] {
        &["Klucz Hugging Face", "Klucz NVIDIA NGC"]
    }
}

impl Control for Models {
    type Msg = ModelsMsg;

    fn view(&self) -> Node<ModelsMsg> {
        let l = &self.locale;
        let keys = things(
            "Klucze",
            self.keys.iter().enumerate().map(|(at, key)| {
                let line = |says: String| Thing::new(key.id, parts::tile("download", key.tone, ""), key.name, says);
                match key.has {
                    Some((who, since)) => line(format!("Konto {who}, dodany {}", l.when(since, false))).state(parts::state(Tone::Good, "działa".into())).opens(ModelsMsg::Open(at)),
                    None => line(key.about.into()).does([Button::new("Dodaj klucz").small().sends(ModelsMsg::Open(at))]),
                }
            }),
        );
        let window = self.open.map(|at| {
            let key = &self.keys[at];
            let does = if key.has.is_some() { "Sprawdź i zmień" } else { "Sprawdź i dodaj" };
            Window::new("key", format!("Klucz {}", key.name))
                .icon("key")
                .size(Size::Small)
                .child(parts::stack([boxed("").child(tentaflow_view::node::text("tv-hint", key.about)), Button::new(format!("Otwórz {}", key.from)).icon("external-link").sends(ModelsMsg::Page)]))
                .child(self.word.view(None).map(ModelsMsg::Word))
                .foot([
                    if key.has.is_some() { Button::new("Usuń").icon("trash").weight(Weight::Quiet).sends(ModelsMsg::Remove) } else { Button::new("Anuluj").weight(Weight::Quiet).sends(ModelsMsg::Close) },
                    boxed("tv-space"),
                    Button::new(does).weight(Weight::Main).busy(self.busy).sends(ModelsMsg::Send),
                ])
                .enter(ModelsMsg::Send)
                .node(l, ModelsMsg::Close)
        });
        let own = if self.kept.on("own") { &["own", "where", "key"][..] } else { &["own"][..] };
        parts::stack([parts::card("Klucze".into(), None).child(keys), parts::card("Modele do kamer".into(), None).child(self.kept.view(own, ModelsMsg::Form))]).maybe(window)
    }

    fn update(&mut self, message: ModelsMsg, cx: &mut Cx<ModelsMsg>) {
        match message {
            ModelsMsg::Form(message) => cx.inside(ModelsMsg::Form, |cx| self.kept.now.update(message, cx)),
            ModelsMsg::Open(at) => (self.word, self.open) = (word(&self.locale), Some(at)),
            ModelsMsg::Word(message) => cx.inside(ModelsMsg::Word, |cx| self.word.update(message, cx)),
            ModelsMsg::Page => cx.focus(self.word.key("key")),
            ModelsMsg::Send => {
                if self.word.read(None, cx).is_some() {
                    self.busy = true;
                    cx.after(ANSWER_MS, ModelsMsg::Sent);
                }
            }
            ModelsMsg::Sent => {
                self.busy = false;
                if let Some(at) = self.open.take() {
                    self.keys[at].has = Some(("szpital-ai", self.now));
                    cx.say(Say::good(format!("Klucz {} działa", self.keys[at].name)));
                }
            }
            ModelsMsg::Remove => {
                if let Some(at) = self.open.take() {
                    self.keys[at].has = None;
                    cx.say(Say::good(format!("Usunięto klucz {}", self.keys[at].name)));
                }
            }
            ModelsMsg::Close => self.open = None,
        }
    }
}
