// ===== File: hl7v2/problem.rs - what is wrong with a message, and where =====

use serde::Serialize;

/// A broken rule. Its code never changes: a console says it in the language of the
/// person who reads, and `hl7_code` says it to the system that sent the message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    TooLarge,
    NotAMessage,
    Separators,
    Segment,
    CharacterSet,
    Letters,
    NothingToEscapeWith,
    Version,
    Structure,
    SegmentMissing,
    SegmentOutOfPlace,
    SegmentRepeats,
    ValueMissing,
    ValueRepeats,
    ValueUnknown,
    ValueWithdrawn,
    Format,
    Code,
    OwnRules,
    NotNow,
}

impl Rule {
    pub fn says(self) -> &'static str {
        match self {
            Self::TooLarge => "the message is larger than the limit",
            Self::NotAMessage => "the message does not begin with MSH",
            Self::Separators => "the separators of the message are not five different signs",
            Self::Segment => {
                "a segment does not begin with three letters or digits and a separator"
            }
            Self::CharacterSet => "the character set is not one this program reads",
            Self::Letters => "a letter does not belong to the character set of the message",
            Self::NothingToEscapeWith => "the message has no sign to escape a separator with",
            Self::Version => "this version of HL7 is not known here",
            Self::Structure => "this kind of message is not known in its version",
            Self::SegmentMissing => "a required segment is missing",
            Self::SegmentOutOfPlace => "a segment stands where this kind of message has none",
            Self::SegmentRepeats => "a segment stands more times than allowed",
            Self::ValueMissing => "a required value is missing",
            Self::ValueRepeats => "a value stands more times than allowed",
            Self::ValueUnknown => "this version has no such value",
            Self::ValueWithdrawn => "this version does not use the value any more",
            Self::Format => "the value is not written as its type says",
            Self::Code => "the code is not in the table of HL7",
            Self::OwnRules => "the rules of the receiver refuse the message",
            Self::NotNow => "the message cannot be taken now, send it again later",
        }
    }

    /// The error of table 0357.
    pub fn hl7_code(self) -> (&'static str, &'static str) {
        match self {
            Self::SegmentMissing | Self::SegmentOutOfPlace | Self::SegmentRepeats => {
                ("100", "Segment sequence error")
            }
            Self::ValueMissing => ("101", "Required field missing"),
            Self::Format | Self::ValueRepeats | Self::ValueUnknown | Self::ValueWithdrawn => {
                ("102", "Data type error")
            }
            Self::Code => ("103", "Table value not found"),
            Self::Structure => ("200", "Unsupported message type"),
            Self::Version => ("203", "Unsupported version id"),
            _ => ("207", "Application internal error"),
        }
    }

    /// Whether the message can be taken in spite of it: a receiver is to pass over what
    /// a newer or an older version added.
    pub fn is_a_remark(self) -> bool {
        matches!(self, Self::ValueUnknown | Self::ValueWithdrawn)
    }
}

/// A rule broken at a place, such as `OBX[2]-5`; no place means the whole message. Never
/// holds the value itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[error("{}{}{place}", rule.says(), if place.is_empty() { "" } else { ": " })]
pub struct Problem {
    pub place: String,
    pub rule: Rule,
}

impl Problem {
    pub fn new(place: impl Into<String>, rule: Rule) -> Self {
        Self {
            place: place.into(),
            rule,
        }
    }
}
