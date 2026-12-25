// =============================================================================
// File: tentaflow-view/src/form.rs
// Purpose: The values of one record while a person fills them in. The kind of a
//          field decides which control it gets, so the same field looks and works
//          the same in a window, in a wizard, in settings and in the grid.
// =============================================================================

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::data::{Choice, Field, FieldKind, Right, Taken, Tone, Value, Wants};
use crate::days::Days;
use crate::files::{self, Drop};
use crate::locale::{plain, Locale};
use crate::node::{boxed, icon, text, Kind, Node, On, Str};
use crate::parts::{self, Button, Weight};
use crate::run::{Cx, Effect, Nested};
use crate::toasts::Say;
use crate::voice::{Dictation, VoiceMsg};

/// A longer list gets a field to look for a choice in.
const SEARCHED: usize = 8;
/// So many letters fit after a switch in half of a form.
const BESIDE: usize = 26;

#[derive(Clone, Debug, PartialEq)]
pub enum FormMsg {
    Type { field: Str, text: String },
    Put { field: Str, value: Value },
    /// The list or the calendar of a field.
    Open(Str),
    Close,
    Search(String),
    Month(i64),
    Day { field: Str, day: i64 },
    Clock { field: Str, text: String },
    Now(Str),
    /// What a given field has goes to the clipboard.
    Copy(Str),
    /// The typed text becomes a tag, or a few when it has commas in it.
    Tag { field: Str, text: String },
    Untag { field: Str, at: usize },
    Step { field: Str, up: bool },
    /// A secret is shown, or hidden again.
    Show(Str),
    /// Files are held over the field, or not any more.
    Held { field: Str, held: bool },
    Take { field: Str, files: Vec<Taken> },
    /// Begins to listen for the field, or ends.
    Speak(Str),
    Voice(VoiceMsg),
    /// A sentence that was spoken; it goes to the end of the text.
    Said(String),
}

/// The field that is spoken to.
#[derive(Clone)]
struct Spoken {
    field: Str,
    voice: Nested<Dictation>,
    /// What was added, sentence by sentence, for taking it back.
    said: Vec<String>,
}

#[derive(Clone, Debug)]
struct Open {
    field: Str,
    search: String,
    month: i64,
}

#[derive(Clone)]
pub struct Form {
    /// Begins the keys of its nodes, so two forms can stand in one tree.
    name: Str,
    fields: Rc<[Field]>,
    locale: Locale,
    /// Typed, word for word; read only when the form is saved.
    texts: HashMap<Str, String>,
    /// Chosen; a value of these kinds is never half ready.
    values: HashMap<Str, Value>,
    wrong: HashMap<Str, Str>,
    open: Option<Open>,
    shown: HashSet<Str>,
    held: Option<Str>,
    spoken: Option<Spoken>,
    touched: bool,
}

/// Kinds a person types. The others are chosen.
fn is_typed(kind: &FieldKind) -> bool {
    !matches!(kind, FieldKind::Choice(_) | FieldKind::Bool | FieldKind::Tags | FieldKind::Right(_) | FieldKind::File(_))
}

/// How a choice is made depends on what there is to choose from.
enum Shape {
    /// Every choice says what it is about.
    Cards,
    /// A few short ones, all in sight.
    Row,
    List,
}

fn shape(choices: &[Choice]) -> Shape {
    if choices.iter().any(|choice| !choice.about.is_empty()) {
        return Shape::Cards;
    }
    let letters: usize = choices.iter().map(|choice| choice.label.chars().count() + 4).sum();
    if choices.len() <= 4 && letters <= 44 { Shape::Row } else { Shape::List }
}

impl Form {
    pub fn new(name: &str, fields: Rc<[Field]>, locale: Locale) -> Form {
        Form {
            name: name.into(),
            fields,
            locale,
            texts: HashMap::new(),
            values: HashMap::new(),
            wrong: HashMap::new(),
            open: None,
            shown: HashSet::new(),
            held: None,
            spoken: None,
            touched: false,
        }
    }

    /// Fills a field in before the person sees it.
    pub fn with(mut self, field: &str, value: Value) -> Form {
        if let Some(own) = self.field(field).cloned() {
            self.take(&own, value);
        }
        self
    }

    fn take(&mut self, field: &Field, value: Value) {
        if is_typed(&field.kind) {
            let text = if field.kind == FieldKind::Secret { String::new() } else { self.locale.typed(field, &value) };
            self.texts.insert(field.id.clone(), text);
        } else {
            self.values.insert(field.id.clone(), value);
        }
    }

    pub fn field(&self, id: &str) -> Option<&Field> {
        self.fields.iter().find(|field| &*field.id == id)
    }

    pub fn fields(&self) -> &[Field] {
        &self.fields
    }

    /// The person changed something that would be lost.
    pub fn touched(&self) -> bool {
        self.touched
    }

    /// The fields that have something else than in `saved`, a copy of this form.
    pub fn changes<'a>(&'a self, saved: &'a Form) -> impl Iterator<Item = &'a Field> {
        let typed = |form: &'a Form, id: &Str| form.texts.get(id).map_or("", |text| text.trim());
        let chosen = |form: &'a Form, id: &Str| form.values.get(id).filter(|value| !value.is_missing());
        self.fields.iter().filter(move |field| field.editable && (typed(self, &field.id) != typed(saved, &field.id) || chosen(self, &field.id) != chosen(saved, &field.id)))
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// The key of the control of a field, for the keyboard.
    pub fn key(&self, field: &str) -> Str {
        format!("{}-{field}", self.name).into()
    }

    pub fn refuse(&mut self, field: &str, says: Str) {
        self.wrong.insert(field.into(), says);
    }

    fn wants(only: Option<&[Str]>, field: &Field) -> bool {
        field.editable && only.is_none_or(|only| only.contains(&field.id))
    }

    /// The value of a field as it is now, also when it cannot be saved yet.
    pub fn value(&self, field: &Field) -> Result<Value, &'static str> {
        if is_typed(&field.kind) {
            return self.locale.read(field, self.texts.get(&field.id).map_or("", String::as_str));
        }
        let mut value = self.values.get(&field.id).cloned().unwrap_or_default();
        // A tag that was typed and not yet closed counts too.
        if let (FieldKind::Tags, Some(tag)) = (&field.kind, self.texts.get(&field.id).map(|text| text.trim()).filter(|text| !text.is_empty())) {
            let mut tags = tags_of(&value);
            tags.push(tag.into());
            value = Value::Many(tags.into());
        }
        self.locale.fits(field, &value).map(|()| value)
    }

    /// All values, or nothing when some are wrong; then they say why and the
    /// first of them gets the keyboard.
    pub fn read<M: 'static>(&mut self, only: Option<&[Str]>, cx: &mut Cx<M>) -> Option<Vec<(Str, Value)>> {
        let fields = self.fields.clone();
        let mut values = Vec::new();
        let mut first = None;
        for field in fields.iter().filter(|field| Form::wants(only, field)) {
            match self.value(field) {
                Ok(value) => {
                    self.wrong.remove(&field.id);
                    values.push((field.id.clone(), value));
                }
                Err(why) => {
                    first = first.or_else(|| Some(self.key(&field.id)));
                    self.wrong.insert(field.id.clone(), self.locale.refused(Some(field), why));
                }
            }
        }
        match first {
            Some(key) => {
                cx.focus(key);
                None
            }
            None => Some(values),
        }
    }

    pub fn update(&mut self, message: FormMsg, cx: &mut Cx<FormMsg>) {
        match message {
            FormMsg::Type { field, text } => {
                self.changed(&field);
                self.texts.insert(field, text);
            }
            FormMsg::Put { field, value } => {
                self.changed(&field);
                self.forget_file(&field, cx);
                self.values.insert(field, value);
                self.open = None;
            }
            FormMsg::Open(field) => {
                if self.open.as_ref().is_some_and(|open| open.field == field) {
                    self.open = None;
                    return;
                }
                let day = self.chosen_day(&field).or_else(|| self.locale.present());
                let month = day.map_or(0, |ms| self.locale.month(ms));
                self.open = Some(Open { field, search: String::new(), month });
            }
            FormMsg::Close => self.open = None,
            FormMsg::Search(text) => {
                if let Some(open) = &mut self.open {
                    open.search = text;
                }
            }
            FormMsg::Month(by) => {
                if let Some(open) = &mut self.open {
                    open.month += by;
                }
            }
            FormMsg::Day { field, day } => {
                let clock = self.has_clock(&field);
                let (_, date) = self.locale.date(day);
                let says = match self.clock_of(&field) {
                    Some(hour) if clock => format!("{date} {hour}"),
                    None if clock => format!("{date} 08:00"),
                    _ => date,
                };
                self.changed(&field);
                if !clock {
                    self.open = None;
                    cx.focus(self.key(&field));
                }
                self.texts.insert(field, says);
            }
            FormMsg::Clock { field, text } => {
                let typed = self.texts.get(&field).map_or("", |text| text.trim());
                let day = match typed.split_once(' ') {
                    Some((day, _)) => day.to_owned(),
                    None if typed.is_empty() => self.locale.present().map_or_else(String::new, |now| self.locale.time(now, false)),
                    None => typed.to_owned(),
                };
                self.changed(&field);
                self.texts.insert(field, format!("{day} {text}"));
            }
            FormMsg::Now(field) => {
                if let Some(now) = self.locale.present() {
                    let says = self.locale.time(now, self.has_clock(&field));
                    self.changed(&field);
                    self.texts.insert(field.clone(), says);
                    self.open = None;
                    cx.focus(self.key(&field));
                }
            }
            FormMsg::Copy(field) => {
                cx.effects.push(Effect::Copy(self.texts.get(&field).cloned().unwrap_or_default()));
                cx.say(Say::good(self.locale.t("copied.it")));
            }
            FormMsg::Tag { field, text: typed } => {
                self.texts.remove(&field);
                let mut tags = tags_of(self.values.get(&field).unwrap_or(&Value::Missing));
                for tag in typed.split(',').map(str::trim).filter(|tag| !tag.is_empty()) {
                    if !tags.iter().any(|own| **own == *tag) {
                        tags.push(tag.into());
                    }
                }
                self.changed(&field);
                self.values.insert(field, Value::Many(tags.into()));
            }
            FormMsg::Untag { field, at } => {
                let mut tags = tags_of(self.values.get(&field).unwrap_or(&Value::Missing));
                if at < tags.len() {
                    tags.remove(at);
                }
                self.changed(&field);
                cx.focus(self.key(&field));
                self.values.insert(field, Value::Many(tags.into()));
            }
            FormMsg::Step { field, up } => {
                let Some(own) = self.field(&field).cloned() else { return };
                let now = self.locale.read_number(self.texts.get(&field).map_or("", String::as_str));
                let (from, to) = own.range.unwrap_or((f64::MIN, f64::MAX));
                let next = now.map_or(from.max(0.0), |now| now + if up { 1.0 } else { -1.0 }).clamp(from, to);
                self.changed(&field);
                self.texts.insert(field, self.locale.typed(&own, &Value::Number(next)));
            }
            FormMsg::Show(field) => {
                if !self.shown.remove(&field) {
                    self.shown.insert(field);
                }
            }
            FormMsg::Held { field, held } => self.held = held.then_some(field),
            FormMsg::Take { field, files } => self.take_file(field, files, cx),
            FormMsg::Speak(field) => {
                if self.spoken.take().is_some_and(|spoken| spoken.field == field) {
                    cx.emit("hush", Vec::new());
                    return;
                }
                cx.emit("speak", vec![("field".into(), Value::Text(field.clone()))]);
                self.spoken = Some(Spoken { field, voice: Nested::new("voice", Dictation::new(self.locale.clone()).small()), said: Vec::new() });
            }
            FormMsg::Voice(message) => self.voice(message, cx),
            FormMsg::Said(says) => {
                let says = says.trim().to_owned();
                let Some(spoken) = self.spoken.as_mut().filter(|_| !says.is_empty()) else { return };
                let field = spoken.field.clone();
                let text = self.texts.entry(field.clone()).or_default();
                if !text.is_empty() && !text.ends_with(char::is_whitespace) {
                    text.push(' ');
                }
                text.push_str(&says);
                spoken.said.push(says);
                self.can_undo(cx);
                self.changed(&field);
            }
        }
    }

    fn take_file(&mut self, field: Str, files: Vec<Taken>, cx: &mut Cx<FormMsg>) {
        self.held = None;
        let Some(FieldKind::File(wants)) = self.field(&field).map(|field| field.kind.clone()) else { return };
        let many = files.len();
        let mut files = files.into_iter();
        let Some(file) = files.next() else { return };
        for other in files {
            cx.effects.push(Effect::Forget(other.ticket));
        }
        self.touched = true;
        let refused = match wants.refuses(&file) {
            Some(why) => Some(self.locale.unwanted(why, &wants, &file)),
            None if many > 1 => Some(self.locale.t("files.only.one").to_owned()),
            None => None,
        };
        match refused {
            Some(says) => {
                cx.effects.push(Effect::Forget(file.ticket));
                self.wrong.insert(field, says.into());
            }
            None => {
                self.wrong.remove(&field);
                self.forget_file(&field, cx);
                self.values.insert(field, Value::File(Rc::new(file)));
            }
        }
    }

    fn forget_file(&self, field: &str, cx: &mut Cx<FormMsg>) {
        if let Some(Value::File(old)) = self.values.get(field) {
            cx.effects.push(Effect::Forget(old.ticket));
        }
    }

    fn can_undo(&mut self, cx: &mut Cx<FormMsg>) {
        if let Some(spoken) = &mut self.spoken {
            let can = !spoken.said.is_empty();
            spoken.voice.update(VoiceMsg::CanUndo(can), cx, FormMsg::Voice);
        }
    }

    fn voice(&mut self, message: VoiceMsg, cx: &mut Cx<FormMsg>) {
        let Some(spoken) = &mut self.spoken else { return };
        for (name, _) in spoken.voice.update(message, cx, FormMsg::Voice) {
            match name {
                "stop" | "close" => {
                    let field = spoken.field.clone();
                    self.spoken = None;
                    cx.emit("hush", Vec::new());
                    cx.focus(self.key(&field));
                    return;
                }
                // The last sentence, when it still stands at the end.
                "undo" => {
                    let (Some(says), Some(text)) = (spoken.said.pop(), self.texts.get_mut(&spoken.field)) else { continue };
                    if let Some(before) = text.strip_suffix(says.as_str()) {
                        *text = before.trim_end().to_owned();
                    }
                    self.can_undo(cx);
                    return;
                }
                other => cx.emit(other, Vec::new()),
            }
        }
    }

    fn changed(&mut self, field: &Str) {
        self.touched = true;
        self.wrong.remove(field);
    }

    fn has_clock(&self, field: &str) -> bool {
        self.field(field).is_some_and(|field| field.kind == FieldKind::Time { clock: true })
    }

    fn clock_of(&self, field: &str) -> Option<String> {
        self.texts.get(field)?.trim().split_once(' ').map(|(_, clock)| clock.trim().to_owned()).filter(|clock| !clock.is_empty())
    }

    fn chosen_day(&self, field: &str) -> Option<i64> {
        self.locale.read_time(self.texts.get(field)?)
    }

    // ---- view -----------------------------------------------------------------

    /// The fields, or some of them in the order they are named.
    pub fn view(&self, only: Option<&[Str]>) -> Node<FormMsg> {
        self.laid("tv-form", only)
    }

    /// The same, each field in a line of its own: what it is on the left, what it
    /// has on the right.
    pub fn lines(&self, only: Option<&[Str]>) -> Node<FormMsg> {
        self.laid("tv-form is-lines", only)
    }

    fn laid(&self, class: &'static str, only: Option<&[Str]>) -> Node<FormMsg> {
        let fields: Vec<&Field> = match only {
            Some(only) => only.iter().filter_map(|id| self.field(id)).filter(|field| field.editable).collect(),
            None => self.fields.iter().filter(|field| field.editable).collect(),
        };
        boxed(class).all(fields.into_iter().map(|field| self.row(field)))
    }

    /// Says which fields may be left empty, or which may not: whichever is said
    /// less often in this form.
    fn marks(&self, field: &Field) -> Option<&'static str> {
        let asked = self.fields.iter().filter(|field| field.editable && !field.given && field.kind != FieldKind::Bool);
        let (must, may): (Vec<_>, Vec<_>) = asked.partition(|field| field.required);
        match (field.required, must.len() < may.len()) {
            _ if field.given => None,
            (true, true) => Some("must"),
            (false, false) => Some("optional"),
            _ => None,
        }
    }

    fn row(&self, field: &Field) -> Node<FormMsg> {
        let t = |key| self.locale.t(key);
        let wrong = self.wrong.get(&field.id).cloned();
        let (is_bool, id) = (field.kind == FieldKind::Bool, field.id.clone());
        let under = match (&wrong, field.about.is_empty()) {
            (Some(says), _) => Some(text("tv-hint is-wrong", says.clone()).attr("role", "alert")),
            (None, false) => Some(text("tv-hint", field.about.clone())),
            _ => None,
        };
        if is_bool {
            let on = matches!(self.values.get(&id).map(Value::real), Some(Value::Bool(true)));
            // Two short ones stand next to each other.
            let short = field.about.is_empty() && field.label.chars().count() <= BESIDE;
            return boxed(if short { "tv-form-row is-bool" } else { "tv-form-row is-bool is-wide" }).key(self.key(&format!("row-{id}"))).child(
                Node::new(Kind::Button, "tv-switch-row")
                    .key(self.key(&id))
                    .child(parts::switch(on, field.label.clone()))
                    .child(boxed("tv-words").child(text("", field.label.clone())).maybe(under))
                    .sends(On::Press, FormMsg::Put { field: id, value: Value::Bool(!on) }),
            );
        }
        let wide = match &field.kind {
            FieldKind::Number { .. } | FieldKind::Time { .. } | FieldKind::Length | FieldKind::Bytes => false,
            FieldKind::Right(_) => false,
            _ => !field.short,
        };
        boxed(if wide { "tv-form-row is-wide" } else { "tv-form-row" })
            .key(self.key(&format!("row-{id}")))
            .child(boxed("tv-label").child(text("", field.label.clone())).maybe(self.marks(field).map(|says| text("tv-label__may", t(says)))))
            .child(self.control(field, wrong.is_some()))
            .maybe(self.spoken.as_ref().filter(|spoken| spoken.field == id).map(|spoken| spoken.voice.view(FormMsg::Voice)))
            .maybe(under)
            .maybe(self.opened(field))
    }

    fn control(&self, field: &Field, wrong: bool) -> Node<FormMsg> {
        let t = |key| self.locale.t(key);
        let id = field.id.clone();
        let typed = self.texts.get(&id).cloned().unwrap_or_default();
        let input = |glyph: Option<&'static str>, kind: Kind| {
            let id = id.clone();
            let own = Node::new(kind, if kind == Kind::Area { "tv-area" } else { "tv-field__input" })
                .key(self.key(&id))
                .attr("value", typed.clone())
                .attr("placeholder", if field.hint.is_empty() { hint_of(&field.kind) } else { field.hint.clone() })
                .attr("aria-label", field.label.clone())
                .attr_if(field.kind.is_number(), "inputmode", "decimal")
                .attr_if(wrong, "aria-invalid", "true")
                .on(On::Input, move |event| Some(FormMsg::Type { field: id.clone(), text: event.text.clone() }));
            (boxed(if wrong { "tv-field is-wrong" } else { "tv-field" }).maybe(glyph.map(icon)), own)
        };
        let small = |glyph: &'static str, says: &'static str, message: FormMsg| {
            Node::new(Kind::Button, "tv-field__do").attr("aria-label", says).attr("title", says).child(icon(glyph)).sends(On::Press, message)
        };
        match &field.kind {
            _ if field.given => {
                let (frame, own) = input(None, Kind::Field);
                frame.with_class("tv-field is-given").child(own.attr("readonly", "")).child(small("copy", t("copy"), FormMsg::Copy(id)))
            }
            FieldKind::Choice(choices) => match shape(choices) {
                Shape::Cards => self.cards(field, choices),
                Shape::Row => self.in_a_row(field, choices),
                Shape::List => self.select(field, wrong),
            },
            FieldKind::Right(_) => self.select(field, wrong),
            FieldKind::Tags => self.tags(field, wrong, typed),
            FieldKind::Long => {
                let (_, area) = input(None, Kind::Area);
                boxed(if wrong { "tv-field is-area is-wrong" } else { "tv-field is-area" }).child(area).maybe(self.speaks(field))
            }
            FieldKind::File(wants) => self.file(field, wants, wrong),
            FieldKind::Secret => {
                let shown = self.shown.contains(&id);
                let (frame, own) = input(None, Kind::Field);
                frame.child(own.attr("type", if shown { "text" } else { "password" }).attr("autocomplete", "new-password")).child(small(
                    if shown { "eye-off" } else { "eye" },
                    t(if shown { "secret.hide" } else { "secret.show" }),
                    FormMsg::Show(id),
                ))
            }
            FieldKind::Time { .. } => {
                let (frame, own) = input(None, Kind::Field);
                frame.key(self.key(&format!("at-{id}"))).child(own).child(small("calendar", t("choose"), FormMsg::Open(id)))
            }
            // A small whole number is also stepped through; a percentage is typed.
            FieldKind::Number { decimals: 0, .. } if field.range.is_some_and(|(from, to)| to - from <= 50.0) => {
                let (frame, own) = input(None, Kind::Field);
                let step = |up| FormMsg::Step { field: id.clone(), up };
                let keys = id.clone();
                let own = own.on(On::Key, move |event| match event.text.as_str() {
                    "ArrowUp" => Some(FormMsg::Step { field: keys.clone(), up: true }),
                    "ArrowDown" => Some(FormMsg::Step { field: keys.clone(), up: false }),
                    _ => None,
                });
                let unit = unit_of(field);
                frame.child(own).maybe(unit).child(small("minus", t("less"), step(false))).child(small("plus", t("more"), step(true)))
            }
            _ => {
                let (frame, own) = input(None, Kind::Field);
                frame.child(own).maybe(unit_of(field)).maybe(self.speaks(field))
            }
        }
    }

    /// The button that listens instead of the keyboard.
    fn speaks(&self, field: &Field) -> Option<Node<FormMsg>> {
        field.spoken.then(|| {
            let on = self.spoken.as_ref().is_some_and(|spoken| spoken.field == field.id);
            let says = self.locale.t(if on { "voice.stop" } else { "voice.start" });
            Node::new(Kind::Button, if on { "tv-field__do is-on" } else { "tv-field__do" }).attr("aria-label", says).attr("title", says).attr("aria-pressed", if on { "true" } else { "false" }).child(icon("mic")).sends(On::Press, FormMsg::Speak(field.id.clone()))
        })
    }

    /// A place for one file, or the file that is in it.
    fn file(&self, field: &Field, wants: &Wants, wrong: bool) -> Node<FormMsg> {
        let l = &self.locale;
        let (held, take) = (field.id.clone(), field.id.clone());
        let hold = move |over| FormMsg::Held { field: held.clone(), held: over };
        let take = move |files| FormMsg::Take { field: take.clone(), files };
        let over = self.held.as_ref() == Some(&field.id);
        let value = self.values.get(&field.id).map(Value::real);
        let (face, name, size) = match value {
            Some(Value::File(file)) => (files::face(file, Tone::Accent), file.name.clone(), Some(l.bytes(file.size))),
            // It was given before; only its name is known here.
            Some(Value::Text(name)) if !name.is_empty() => (parts::tile(files::glyph(name), Tone::Accent, ""), name.clone(), None),
            _ => {
                let label = if field.hint.is_empty() { l.t(if wants.pictures { "files.drop.picture" } else { "files.drop" }).into() } else { field.hint.clone() };
                return Drop { wants, label, about: l.wants(wants).into(), over, small: true, wrong }.node(l, hold, take).key(self.key(&field.id));
            }
        };
        let change = files::taking(Node::new(Kind::Button, "tv-btn tv-btn--plain is-small").key(self.key(&field.id)), wants, hold.clone(), take.clone()).child(text("tv-btn__label", l.t("files.change")));
        files::taking(boxed(if over { "tv-given is-over" } else { "tv-given" }), wants, hold, take)
            .child(face)
            .child(boxed("tv-words").child(text("tv-name", name)).maybe(size.map(|size| text("tv-under", size))))
            .child(change)
            .child(Button::new(l.t("remove")).icon("trash").bare().small().weight(Weight::Quiet).sends(FormMsg::Put { field: field.id.clone(), value: Value::Missing }))
    }

    fn picked<'a>(&'a self, field: &Field) -> Option<&'a str> {
        self.values.get(&field.id).and_then(Value::text)
    }

    /// Pressing the chosen one again takes it back when the field may stay empty.
    fn choose(&self, field: &Field, value: &str) -> FormMsg {
        let back = !field.required && self.picked(field) == Some(value);
        FormMsg::Put { field: field.id.clone(), value: if back { Value::Missing } else { Value::Text(value.into()) } }
    }

    fn cards(&self, field: &Field, choices: &[Choice]) -> Node<FormMsg> {
        boxed(if choices.len() % 2 == 0 { "tv-cards is-even" } else { "tv-cards" }).key(self.key(&field.id)).attr("role", "radiogroup").attr("aria-label", field.label.clone()).all(choices.iter().map(|choice| {
            let on = self.picked(field) == Some(&*choice.value);
            let node = Node::new(Kind::Button, if on { "tv-offer is-on" } else { "tv-offer" })
                .attr("role", "radio")
                .attr("aria-checked", if on { "true" } else { "false" })
                .attr_if(choice.off.is_some(), "disabled", "")
                .child(boxed("tv-offer__title").maybe(choice.icon.map(icon)).child(text("", choice.label.clone())))
                .child(text("tv-offer__about", choice.about.clone()))
                .maybe(choice.off.clone().map(|why| text("tv-offer__off", why)));
            if choice.off.is_some() { node } else { node.sends(On::Press, self.choose(field, &choice.value)) }
        }))
    }

    fn in_a_row(&self, field: &Field, choices: &[Choice]) -> Node<FormMsg> {
        boxed("tv-options").key(self.key(&field.id)).attr("role", "radiogroup").attr("aria-label", field.label.clone()).all(choices.iter().map(|choice| {
            let on = self.picked(field) == Some(&*choice.value);
            let node = Node::new(Kind::Button, if on { "tv-option is-on" } else { "tv-option" })
                .attr("role", "radio")
                .attr("aria-checked", if on { "true" } else { "false" })
                .attr_if(choice.off.is_some(), "disabled", "")
                .attr_if(choice.off.is_some(), "title", choice.off.clone().unwrap_or_else(|| "".into()))
                .child(marked(choice));
            if choice.off.is_some() { node } else { node.sends(On::Press, self.choose(field, &choice.value)) }
        }))
    }

    /// The closed list; it opens under itself, on a phone from the bottom.
    fn select(&self, field: &Field, wrong: bool) -> Node<FormMsg> {
        let id = field.id.clone();
        let open = self.open.as_ref().is_some_and(|open| open.field == id);
        let says = match (self.values.get(&id), &field.kind) {
            (Some(value), FieldKind::Right(kind)) if !value.is_missing() => right_words(&self.locale, *kind, value),
            (Some(value), _) if !value.is_missing() => match value.text().and_then(|value| field.choice(value)) {
                Some(choice) => marked(choice),
                None => text("", self.locale.show(field, value)),
            },
            _ => text("tv-select__none", if field.hint.is_empty() { self.locale.t("choose").into() } else { field.hint.clone() }),
        };
        let mut class = String::from("tv-field tv-select");
        if wrong {
            class.push_str(" is-wrong");
        }
        if open {
            class.push_str(" is-open");
        }
        let opens = FormMsg::Open(id.clone());
        Node::new(Kind::Button, class)
            .key(self.key(&id))
            .attr("aria-haspopup", "listbox")
            .attr("aria-expanded", if open { "true" } else { "false" })
            .attr("aria-label", field.label.clone())
            .child(says)
            .child(icon("chevron-down"))
            .sends(On::Press, opens.clone())
            .on(On::Key, move |event| matches!(event.text.as_str(), "ArrowDown" | "ArrowUp").then(|| opens.clone()))
    }

    fn tags(&self, field: &Field, wrong: bool, typed: String) -> Node<FormMsg> {
        let id = field.id.clone();
        let tags = tags_of(self.values.get(&id).unwrap_or(&Value::Missing));
        let many = tags.len();
        let chips = tags.into_iter().enumerate().map(|(at, tag)| {
            boxed("tv-chip is-own")
                .child(text("", tag.clone()))
                .child(Node::new(Kind::Button, "tv-chip__out").attr("aria-label", format!("{}: {tag}", self.locale.t("remove"))).child(icon("x")).sends(On::Press, FormMsg::Untag { field: id.clone(), at }))
        });
        let (name, keyed, left) = (id.clone(), id.clone(), id.clone());
        let empty = typed.trim().is_empty();
        let (on_leave, on_enter) = (typed.clone(), typed.clone());
        boxed(if wrong { "tv-field is-many is-wrong" } else { "tv-field is-many" }).all(chips).child(
            Node::new(Kind::Field, "tv-field__input")
                .key(self.key(&id))
                .attr("value", typed)
                .attr("placeholder", if many > 0 { "".into() } else { field.hint.clone() })
                .attr("aria-label", field.label.clone())
                .on(On::Input, move |event| Some(if event.text.contains(',') { FormMsg::Tag { field: name.clone(), text: event.text.clone() } } else { FormMsg::Type { field: name.clone(), text: event.text.clone() } }))
                .on(On::Blur, move |_| (!empty).then(|| FormMsg::Tag { field: left.clone(), text: on_leave.clone() }))
                .on(On::Key, move |event| match event.text.as_str() {
                    "Enter" if !empty => Some(FormMsg::Tag { field: keyed.clone(), text: on_enter.clone() }),
                    "Backspace" if empty && many > 0 => Some(FormMsg::Untag { field: keyed.clone(), at: many - 1 }),
                    _ => None,
                }),
        )
    }

    /// The list or the calendar that hangs under its field.
    fn opened(&self, field: &Field) -> Option<Node<FormMsg>> {
        let open = self.open.as_ref().filter(|open| open.field == field.id)?;
        let id = field.id.clone();
        let time = matches!(field.kind, FieldKind::Time { .. });
        let pop = Node::new(Kind::Overlay, if time { "tv-pop tv-pop--days" } else { "tv-pop tv-pop--menu" })
            .key(self.key(&format!("pop-{id}")))
            .leaves(120)
            .attr("anchor", self.key(&if time { format!("at-{id}") } else { id.to_string() }))
            .attr("aria-label", field.label.clone())
            .sends(On::Dismiss, FormMsg::Close);
        Some(match &field.kind {
            FieldKind::Time { clock } => {
                let chosen = self.chosen_day(&id).map(|ms| self.locale.day_of(ms));
                let (day_of, typed) = (id.clone(), id.clone());
                pop.attr("role", "dialog").attr("side", "end").child(
                    Days { locale: &self.locale, month: open.month, chosen: chosen.map(|day| (day, day)) }
                        .node(FormMsg::Month, move |day| FormMsg::Day { field: day_of.clone(), day }),
                ).child(
                    boxed("tv-days__foot")
                        .maybe(clock.then(|| {
                            boxed("tv-field is-clock").child(icon("clock")).child(
                                Node::new(Kind::Field, "tv-field__input")
                                    .attr("value", self.clock_of(&id).unwrap_or_default())
                                    .attr("placeholder", "08:00")
                                    .attr("inputmode", "numeric")
                                    .attr("aria-label", self.locale.t("day.clock"))
                                    .on(On::Input, move |event| Some(FormMsg::Clock { field: typed.clone(), text: event.text.clone() }))
                                    .on(On::Key, |event| (event.text == "Enter").then_some(FormMsg::Close)),
                            )
                        }))
                        .child(boxed("tv-space"))
                        .child(Button::new(self.locale.t(if *clock { "now" } else { "day.today" })).small().weight(Weight::Quiet).sends(FormMsg::Now(id))),
                )
            }
            FieldKind::Right(kind) => {
                let own = self.values.get(&id).cloned().unwrap_or_default();
                pop.attr("role", "listbox").attr("fit", "anchor").all(right_items(&self.locale, *kind, &own, !field.required, move |value| FormMsg::Put { field: id.clone(), value }))
            }
            FieldKind::Choice(choices) => {
                let word = plain(open.search.trim());
                let found: Vec<&Choice> = choices.iter().filter(|choice| word.is_empty() || plain(&choice.label).contains(&word)).collect();
                let first = found.iter().find(|choice| choice.off.is_none()).map(|choice| self.choose(field, &choice.value));
                let nothing = found.is_empty();
                let items = found.into_iter().map(|choice| {
                    let on = self.picked(field) == Some(&*choice.value);
                    let node = Node::new(Kind::Button, if on { "tv-item is-on" } else { "tv-item" })
                        .attr("role", "option")
                        .attr("aria-selected", if on { "true" } else { "false" })
                        .attr_if(choice.off.is_some(), "disabled", "")
                        .child(marked(choice))
                        .maybe(choice.off.clone().map(|why| text("tv-item__says", why)))
                        .maybe(on.then(|| icon("check")));
                    if choice.off.is_some() { node } else { node.sends(On::Press, self.choose(field, &choice.value)) }
                });
                pop.attr("role", "listbox")
                    .attr("fit", "anchor")
                    .maybe((choices.len() > SEARCHED).then(|| {
                        parts::Field::new(self.locale.t("search"), open.search.clone()).hint(self.locale.t("search")).icon("search").node(None, |text| FormMsg::Search(text.to_owned()), None).on(On::Key, move |event| {
                            if event.text == "Enter" { first.clone().or(Some(FormMsg::Close)) } else { None }
                        })
                    }))
                    .child(boxed("tv-pop__list").all(items))
                    .maybe(nothing.then(|| text("tv-pop__none", self.locale.with("choose.none", &[open.search.trim()]))))
            }
            _ => return None,
        })
    }

    /// What was filled in, in the words it will be seen in later: the last step
    /// of a wizard, a question before something is sent.
    pub fn summary(&self, only: Option<&[Str]>) -> Node<FormMsg> {
        let rows = self.fields.iter().filter(|field| !field.given && Form::wants(only, field)).filter_map(|field| {
            let value = self.value(field).ok().filter(|value| !value.is_missing())?;
            let says = self.locale.show(field, &value);
            Some((field.label.clone(), text("", says)))
        });
        parts::facts(rows)
    }
}

fn tags_of(value: &Value) -> Vec<Str> {
    match value.real() {
        Value::Many(tags) => tags.to_vec(),
        _ => Vec::new(),
    }
}

fn unit_of(field: &Field) -> Option<Node<FormMsg>> {
    match &field.kind {
        FieldKind::Number { unit, .. } if !unit.is_empty() => Some(text("tv-field__unit", unit.split('|').next_back().unwrap_or("").to_owned())),
        _ => None,
    }
}

/// How the value is written, when the field does not say it itself.
fn hint_of(kind: &FieldKind) -> Str {
    match kind {
        FieldKind::Time { clock: true } => "2026-12-24 08:00",
        FieldKind::Time { clock: false } => "2026-12-24",
        FieldKind::Bytes => "500 GB",
        FieldKind::Length => "1 min 30 s",
        _ => "",
    }
    .into()
}

/// A choice with its own picture, dot or square; without a tone only its words.
fn marked<M: 'static>(choice: &Choice) -> Node<M> {
    match (choice.icon, choice.tone) {
        (Some(glyph), _) => boxed("tv-mark").child(icon(glyph)).child(text("", choice.label.clone())),
        (None, Tone::Plain) => text("", choice.label.clone()),
        (None, Tone::Data(_)) => parts::mark(choice.tone, choice.label.clone()),
        (None, tone) => parts::state(tone, choice.label.clone()),
    }
}

/// The right with its sign, and where it comes from when it is not set here.
pub fn right_words<M: 'static>(locale: &Locale, kind: Right, value: &Value) -> Node<M> {
    let right = value.text().unwrap_or("none");
    let says: Str = match value.from() {
        Some(from) => locale.with("right.from", &[locale.right(right), from]).into(),
        None => locale.right(right).into(),
    };
    boxed("tv-right-words").child(parts::right(kind, value, says.clone())).child(text("", says))
}

/// Everything a right can be set to, and going back to what comes from above.
/// `inherits`: it may also be left to what is above.
pub fn right_items<M: 'static>(locale: &Locale, kind: Right, value: &Value, inherits: bool, put: impl Fn(Value) -> M + Clone + 'static) -> Vec<Node<M>> {
    let own = if value.from().is_some() { None } else { value.text() };
    let one = |on: bool, sign: Node<M>, says: Str, next: Value| {
        let put = put.clone();
        Node::new(Kind::Button, if on { "tv-item is-on" } else { "tv-item" })
            .attr("role", "option")
            .attr("aria-selected", if on { "true" } else { "false" })
            .child(sign)
            .child(text("tv-item__label", says))
            .maybe(on.then(|| icon("check")))
            .on(On::Press, move |_| Some(put(next.clone())))
    };
    let mut nodes: Vec<Node<M>> = kind
        .values()
        .iter()
        .map(|right| {
            let value = Value::Text((*right).into());
            one(own == Some(*right), parts::right(kind, &value, "".into()), locale.right(right).into(), value.clone())
        })
        .collect();
    if !inherits {
        return nodes;
    }
    nodes.push(boxed("tv-pop__line"));
    let says: Str = match value.from() {
        Some(from) => format!("{}: {}", locale.t("right.inherit"), locale.with("right.from", &[locale.right(value.text().unwrap_or("none")), from])).into(),
        None => locale.t("right.inherit").into(),
    };
    nodes.push(one(own.is_none(), parts::right(kind, &Value::Missing, "".into()), says, Value::Missing));
    nodes
}
