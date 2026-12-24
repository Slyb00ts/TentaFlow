// =============================================================================
// File: tentaflow-view/src/data/value.rs
// Purpose: Values, fields and rows.
// =============================================================================

use std::fmt;
use std::rc::Rc;

use crate::node::Str;

/// Identity of a row. Two rows of one source never share it.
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
}

impl Value {
    pub fn number(&self) -> Option<f64> {
        match self {
            Value::Number(n) => Some(*n),
            Value::Time(ms) => Some(*ms as f64),
            _ => None,
        }
    }

    pub fn text(&self) -> Option<&str> {
        match self {
            Value::Text(text) => Some(text),
            _ => None,
        }
    }

    pub fn is_missing(&self) -> bool {
        matches!(self, Value::Missing) || matches!(self, Value::Text(text) if text.is_empty())
    }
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
}

impl Choice {
    pub fn new(value: &str, label: &str, tone: Tone) -> Choice {
        Choice { value: value.into(), label: label.into(), tone, icon: None }
    }

    pub fn icon(mut self, icon: &'static str) -> Choice {
        self.icon = Some(icon);
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum FieldKind {
    Text,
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
}

impl Field {
    pub fn new(id: &str, label: &str, kind: FieldKind) -> Field {
        Field { id: id.into(), label: label.into(), kind, editable: true, required: false }
    }

    pub fn fixed(mut self) -> Field {
        self.editable = false;
        self
    }

    pub fn required(mut self) -> Field {
        self.required = true;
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
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub id: Id,
    pub values: Vec<Value>,
    pub has_children: bool,
    /// Under a filter: the row itself does not match, a row below it does.
    pub only_path: bool,
}
