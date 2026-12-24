// ===== File: fhir/problem.rs - what is wrong with a resource, and where =====

use std::fmt;

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Error,
    Warning,
    /// Nobody can say from here whether it is right. Never the same as "fine".
    NotChecked,
}

/// A broken rule. Its code never changes: a console says it in the language of the
/// person who reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    TooLarge,
    NotJson,
    NotXml,
    DocumentType,
    CharacterSet,
    NotAResource,
    Unknown,
    WrongNamespace,
    OutOfOrder,
    Twice,
    Shape,
    Empty,
    Missing,
    TooMany,
    Format,
    TooLong,
    Type,
    Code,
    CodeNotChecked,
    Value,
    ValueNotChecked,
    ReferenceForm,
    ReferenceTarget,
    ReferenceName,
    ReferenceMissing,
    Address,
    RelativeSystem,
    SameId,
    Constraint,
    Advice,
    ConstraintNotChecked,
    ExtensionPlace,
    ExtensionNotChecked,
    ProfileNotChecked,
    OutsideSlices,
}

impl Rule {
    pub fn level(self) -> Level {
        match self {
            Self::Advice | Self::ReferenceName | Self::ExtensionPlace => Level::Warning,
            Self::CodeNotChecked
            | Self::ValueNotChecked
            | Self::ConstraintNotChecked
            | Self::ExtensionNotChecked
            | Self::ProfileNotChecked => Level::NotChecked,
            _ => Level::Error,
        }
    }

    pub fn says(self) -> &'static str {
        match self {
            Self::TooLarge => "the document is larger than the limit",
            Self::NotJson => "the text is not JSON",
            Self::NotXml => "the text is not XML",
            Self::DocumentType => "the XML has a document type or an entity of its own",
            Self::CharacterSet => "the character set is not one this program reads",
            Self::NotAResource => "this is not a resource of FHIR R4",
            Self::Unknown => "there is no such element here",
            Self::WrongNamespace => "the element is in a wrong namespace",
            Self::OutOfOrder => "the element stands in a wrong place among the others",
            Self::Twice => "the name stands twice",
            Self::Shape => "the element is a list where one value is due, or the other way round",
            Self::Empty => "the element is empty",
            Self::Missing => "a required element is missing",
            Self::TooMany => "the element stands more times than allowed",
            Self::Format => "the value is not written as its type says",
            Self::TooLong => "the text is longer than allowed",
            Self::Type => "the value is of a type not allowed here",
            Self::Code => "the code is not in the required dictionary",
            Self::CodeNotChecked => "the code was not checked, its dictionary is not loaded",
            Self::Value => "the value is not the one the profile demands",
            Self::ValueNotChecked => {
                "the value the profile demands is in a dictionary that is not loaded"
            }
            Self::ReferenceForm => "the reference is not written as references are",
            Self::ReferenceTarget => "the reference leads to a resource of a wrong kind",
            Self::ReferenceName => "the reference names a kind of resource not foreseen here",
            Self::ReferenceMissing => "the resource the reference leads to is not in the document",
            Self::Address => "the address of the entry is not that of the resource in it",
            Self::RelativeSystem => "the system is named by an address that is not whole",
            Self::SameId => "another resource inside this one has the same id",
            Self::Constraint => "a rule of the standard is broken",
            Self::Advice => "the standard advises otherwise",
            Self::ConstraintNotChecked => "a rule of the standard was not checked",
            // The published lists of places are known to be short: HL7 has been adding to them
            // since R4, and its own documents of R4 go beyond them.
            Self::ExtensionPlace => "the standard does not foresee the extension here",
            Self::ExtensionNotChecked => "the extension is not known here",
            Self::ProfileNotChecked => "the profile is not known here",
            Self::OutsideSlices => "the profile has no room for this element",
        }
    }
}

/// A rule broken at a place, such as `Patient.name[0].family`. Never holds the value.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, thiserror::Error)]
#[error("{}{}{place}{}{about}", rule.says(), if place.is_empty() { "" } else { ": " },
    if about.is_empty() { "" } else { ", " })]
pub struct Problem {
    pub place: String,
    pub rule: Rule,
    /// What the definitions say about it: a type, a dictionary, a rule and its words.
    pub about: String,
}

impl Problem {
    pub fn new(place: impl fmt::Display, rule: Rule) -> Self {
        Self::about(place, rule, "")
    }

    pub fn about(place: impl fmt::Display, rule: Rule, about: impl Into<String>) -> Self {
        Self {
            place: place.to_string(),
            rule,
            about: about.into(),
        }
    }
}

/// The way from the resource to an element. It becomes a text only when something is
/// wrong there.
#[derive(Clone, Copy)]
pub(super) struct Trail<'a> {
    above: Option<&'a Trail<'a>>,
    name: &'a str,
    index: Option<usize>,
}

impl<'a> Trail<'a> {
    pub fn start(name: &'a str) -> Self {
        Self {
            above: None,
            name,
            index: None,
        }
    }

    pub fn to<'b>(&'b self, name: &'b str) -> Trail<'b> {
        Trail {
            above: Some(self),
            name,
            index: None,
        }
    }

    pub fn nth(self, index: Option<usize>) -> Self {
        Self { index, ..self }
    }
}

impl fmt::Display for Trail<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(above) = self.above {
            write!(out, "{above}.")?;
        }
        out.write_str(name_to_show(self.name))?;
        match self.index {
            Some(index) => write!(out, "[{index}]"),
            None => Ok(()),
        }
    }
}

/// A document can have anything for a name, also a value put in a wrong place.
fn name_to_show(name: &str) -> &str {
    let is_plain = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let is_a_name = name.len() <= 64 && name.starts_with(|c: char| c.is_ascii_alphabetic());
    if is_a_name && name.chars().all(is_plain) {
        name
    } else {
        "?"
    }
}
