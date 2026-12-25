// =============================================================================
// File: tentaflow-view/src/data/value.rs
// Purpose: Values, fields and rows.
// =============================================================================

use std::fmt;
use std::rc::Rc;

use crate::node::Str;

/// Identity of a row. Two rows of one source never share it.
#[cfg_attr(feature = "wire", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Id {
    Number(u64),
    Text(Str),
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Id::Number(id) => write!(f, "{id}"),
            Id::Text(id) => f.write_str(id),
        }
    }
}

#[cfg_attr(feature = "wire", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Value {
    #[default]
    Missing,
    Bool(bool),
    Number(f64),
    /// Milliseconds since 1970, UTC.
    Time(i64),
    Text(Str),
    Many(Rc<[Str]>),
    File(Rc<Taken>),
    /// Not set here: it comes from above (a group, the settings of the whole
    /// place), and `from` says from where in words of a person.
    Inherited { value: Rc<Value>, from: Str },
}

impl Value {
    /// What counts, wherever it was set.
    pub fn real(&self) -> &Value {
        match self {
            Value::Inherited { value, .. } => value.real(),
            own => own,
        }
    }

    pub fn from(&self) -> Option<&Str> {
        match self {
            Value::Inherited { from, .. } => Some(from),
            _ => None,
        }
    }

    pub fn number(&self) -> Option<f64> {
        match self.real() {
            Value::Number(n) => Some(*n),
            Value::Time(ms) => Some(*ms as f64),
            _ => None,
        }
    }

    pub fn text(&self) -> Option<&str> {
        match self.real() {
            Value::Text(text) => Some(text),
            Value::File(file) => Some(&file.name),
            _ => None,
        }
    }

    pub fn is_missing(&self) -> bool {
        match self.real() {
            Value::Missing => true,
            Value::Text(text) => text.is_empty(),
            Value::Many(texts) => texts.is_empty(),
            _ => false,
        }
    }
}

/// A file a person gave. What is in it stays with the surface, which gives it to
/// whoever has the ticket.
#[cfg_attr(feature = "wire", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Debug, PartialEq)]
pub struct Taken {
    pub ticket: u32,
    pub name: Str,
    /// Where it was in the folder that was given: `2026/12/scan.dcm`.
    pub path: Str,
    pub size: f64,
    /// `image/png`, or nothing when nobody knows.
    pub kind: Str,
    /// Address it can be shown from, for a picture.
    pub picture: Option<Str>,
    /// A folder where files were asked for.
    pub is_folder: bool,
}

impl Taken {
    /// A drawing in SVG is text. What a file really is shows when it is opened.
    pub fn looks_like_picture(&self) -> bool {
        self.kind.starts_with("image/") && *self.kind != *"image/svg+xml"
    }
}

/// Which files are taken.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Wants {
    /// Ends of the names, `csv` or `tar.gz`; none means every file.
    pub ends: Rc<[Str]>,
    pub most: Option<f64>,
    pub many: bool,
    /// A whole folder is given at once.
    pub folder: bool,
    /// They are pictures, and are shown.
    pub pictures: bool,
    /// What the window for choosing files offers first, `text/*,.md`, when that
    /// is not all that is taken.
    pub offers: Str,
}

impl Wants {
    pub fn any() -> Wants {
        Wants::default()
    }

    pub fn ends(ends: &[&str]) -> Wants {
        Wants { ends: ends.iter().map(|end| Str::from(*end)).collect(), ..Wants::default() }
    }

    pub fn pictures() -> Wants {
        Wants { pictures: true, ..Wants::ends(&["png", "jpg", "jpeg", "webp"]) }
    }

    pub fn most(mut self, bytes: f64) -> Wants {
        self.most = Some(bytes);
        self
    }

    pub fn offers(mut self, kinds: &str) -> Wants {
        self.offers = kinds.into();
        self
    }

    pub fn many(mut self) -> Wants {
        self.many = true;
        self
    }

    pub fn folder(mut self) -> Wants {
        self.folder = true;
        self.many = true;
        self
    }

    /// Why the file is not taken, as `Locale::unwanted` says it.
    pub fn refuses(&self, file: &Taken) -> Option<Unwanted> {
        if file.is_folder {
            return Some(Unwanted::Folder);
        }
        let name = file.name.to_lowercase();
        if !self.ends.is_empty() && !self.ends.iter().any(|end| name.strip_suffix(&**end).is_some_and(|rest| rest.ends_with('.'))) {
            return Some(Unwanted::Kind);
        }
        self.most.filter(|most| file.size > *most).map(|_| Unwanted::Size)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unwanted {
    Folder,
    Kind,
    Size,
}

/// Meaning of a colour. The stylesheet knows the colour, nobody else does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Plain,
    Accent,
    Good,
    Info,
    Warn,
    Bad,
    /// Things without good and bad: kinds, series. 1 to 5.
    Data(u8),
}

impl Tone {
    pub fn name(self) -> &'static str {
        match self {
            Tone::Plain => "plain",
            Tone::Accent => "accent",
            Tone::Good => "good",
            Tone::Info => "info",
            Tone::Warn => "warn",
            Tone::Bad => "bad",
            Tone::Data(1) => "data-1",
            Tone::Data(2) => "data-2",
            Tone::Data(3) => "data-3",
            Tone::Data(4) => "data-4",
            Tone::Data(_) => "data-5",
        }
    }

    pub fn from_name(name: &str) -> Tone {
        match name {
            "accent" => Tone::Accent,
            "good" => Tone::Good,
            "info" => Tone::Info,
            "warn" => Tone::Warn,
            "bad" => Tone::Bad,
            "data-1" => Tone::Data(1),
            "data-2" => Tone::Data(2),
            "data-3" => Tone::Data(3),
            "data-4" => Tone::Data(4),
            "data-5" => Tone::Data(5),
            _ => Tone::Plain,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub value: Str,
    pub label: Str,
    pub tone: Tone,
    pub icon: Option<&'static str>,
    /// A sentence that helps to choose.
    pub about: Str,
    /// Why it cannot be chosen now; the choice stays visible.
    pub off: Option<Str>,
}

impl Choice {
    pub fn new(value: &str, label: &str, tone: Tone) -> Choice {
        Choice { value: value.into(), label: label.into(), tone, icon: None, about: "".into(), off: None }
    }

    pub fn about(mut self, about: &str) -> Choice {
        self.about = about.into();
        self
    }

    pub fn off(mut self, why: &str) -> Choice {
        self.off = Some(why.into());
        self
    }

    pub fn icon(mut self, icon: &'static str) -> Choice {
        self.icon = Some(icon);
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum FieldKind {
    Text,
    /// More than one line.
    Long,
    /// Typed, never shown again.
    Secret,
    Number { decimals: u8, unit: Str },
    /// `clock` false shows the day alone.
    Time { clock: bool },
    /// Milliseconds something took.
    Length,
    Bytes,
    Bool,
    Choice(Rc<[Choice]>),
    Person,
    Tags,
    /// One file, chosen or dropped.
    File(Wants),
    /// What somebody may do; a right that is not set here is inherited.
    Right(Right),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Right {
    /// Has it or not: `allow`, `deny`.
    Has,
    /// How much: `none`, `read`, `write`, `delete`; each has what is before it.
    Level,
}

impl Right {
    pub fn values(self) -> &'static [&'static str] {
        match self {
            Right::Has => &["allow", "deny"],
            Right::Level => &["read", "write", "delete", "none"],
        }
    }
}

impl FieldKind {
    pub fn is_number(&self) -> bool {
        matches!(self, FieldKind::Number { .. } | FieldKind::Length | FieldKind::Bytes)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub id: Str,
    pub label: Str,
    pub kind: FieldKind,
    /// A person may change it.
    pub editable: bool,
    /// A row without it is refused.
    pub required: bool,
    /// The sentence under the field of a form.
    pub about: Str,
    /// What stands in the empty field.
    pub hint: Str,
    /// Its text is short, so half of a form is enough for it.
    pub short: bool,
    /// It can be spoken instead of typed.
    pub spoken: bool,
    /// It stands here only to be copied into another program.
    pub given: bool,
    /// Numbers outside are refused before they are sent.
    pub range: Option<(f64, f64)>,
}

impl Field {
    pub fn new(id: &str, label: &str, kind: FieldKind) -> Field {
        Field { id: id.into(), label: label.into(), kind, editable: true, required: false, about: "".into(), hint: "".into(), short: false, spoken: false, given: false, range: None }
    }

    pub fn fixed(mut self) -> Field {
        self.editable = false;
        self
    }

    pub fn required(mut self) -> Field {
        self.required = true;
        self
    }

    pub fn about(mut self, about: &str) -> Field {
        self.about = about.into();
        self
    }

    pub fn short(mut self) -> Field {
        self.short = true;
        self
    }

    pub fn given(mut self) -> Field {
        self.given = true;
        self
    }

    pub fn spoken(mut self) -> Field {
        self.spoken = true;
        self
    }

    pub fn hint(mut self, hint: &str) -> Field {
        self.hint = hint.into();
        self
    }

    pub fn range(mut self, from: f64, to: f64) -> Field {
        self.range = Some((from, to));
        self
    }

    pub fn choice(&self, value: &str) -> Option<&Choice> {
        match &self.kind {
            FieldKind::Choice(choices) => choices.iter().find(|choice| &*choice.value == value),
            _ => None,
        }
    }
}

/// One row, its values in the order of the fields of the source.
#[cfg_attr(feature = "wire", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub id: Id,
    pub values: Vec<Value>,
    pub has_children: bool,
    /// Under a filter: the row itself does not match, a row below it does.
    pub only_path: bool,
    /// Nobody may change this row here.
    pub fixed: bool,
}

impl Record {
    pub fn new(id: Id, values: Vec<Value>) -> Record {
        Record { id, values, has_children: false, only_path: false, fixed: false }
    }
}
