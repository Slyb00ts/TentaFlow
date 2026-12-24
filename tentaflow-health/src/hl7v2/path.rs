// ===== File: hl7v2/path.rs - where a value of a message stands =====
//
// `PID-5.1` is the first component of the fifth field, `PID-3[2].4.1` a subcomponent
// of its second repetition, `OBX[3]-5` a field of the third segment of that name.
// What is not said is the first one, and `OBX[*]-5` asks for all of them.

use std::fmt;
use std::str::FromStr;

/// Far above what the standard has; keeps a typing mistake from asking for a
/// message of a million empty fields.
const HIGHEST: usize = 999;

/// Which one of the things that may repeat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Which {
    /// Nothing is said.
    First,
    /// Counts from one, like everything here.
    At(usize),
    Every,
}

impl Which {
    pub(super) fn holds(self, at: usize) -> bool {
        match self {
            Self::First => at == 1,
            Self::At(one) => at == one,
            Self::Every => true,
        }
    }

    /// The number of the only one it means.
    pub(super) fn only(self) -> Option<usize> {
        match self {
            Self::First => Some(1),
            Self::At(one) => Some(one),
            Self::Every => None,
        }
    }
}

impl fmt::Display for Which {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::First => Ok(()),
            Self::At(one) => write!(out, "[{one}]"),
            Self::Every => out.write_str("[*]"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Path {
    pub segment: String,
    /// Which segment of this name.
    pub occurrence: Which,
    pub field: usize,
    pub repetition: Which,
    pub component: Option<usize>,
    pub subcomponent: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a place is written like PID-5, PID-5.1, PID-3[2].4.1 or OBX[3]-5")]
pub struct NotAPlace;

fn number(text: &str) -> Result<usize, NotAPlace> {
    let is_plain = !text.starts_with('0') && text.bytes().all(|byte| byte.is_ascii_digit());
    match text.parse() {
        Ok(number) if is_plain && number <= HIGHEST => Ok(number),
        _ => Err(NotAPlace),
    }
}

/// `OBX[3]` as the name and the number.
fn numbered(text: &str) -> Result<(&str, Which), NotAPlace> {
    let Some((name, rest)) = text.split_once('[') else {
        return Ok((text, Which::First));
    };
    match rest.strip_suffix(']').ok_or(NotAPlace)? {
        "*" => Ok((name, Which::Every)),
        index => Ok((name, Which::At(number(index)?))),
    }
}

pub(super) fn is_segment_name(name: &str) -> bool {
    name.len() == 3 && name.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

impl FromStr for Path {
    type Err = NotAPlace;

    fn from_str(text: &str) -> Result<Self, NotAPlace> {
        let (segment, value) = text.trim().split_once('-').ok_or(NotAPlace)?;
        let (name, occurrence) = numbered(segment)?;
        if !is_segment_name(name) {
            return Err(NotAPlace);
        }
        let mut parts = value.split('.');
        let (field, repetition) = numbered(parts.next().unwrap_or_default())?;
        let field = number(field)?;
        let component = parts.next().map(number).transpose()?;
        let subcomponent = parts.next().map(number).transpose()?;
        if parts.next().is_some() {
            return Err(NotAPlace);
        }
        Ok(Self {
            segment: name.to_ascii_uppercase(),
            occurrence,
            field,
            repetition,
            component,
            subcomponent,
        })
    }
}

impl fmt::Display for Path {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            segment,
            occurrence,
            field,
            repetition,
            ..
        } = self;
        write!(out, "{segment}{occurrence}-{field}{repetition}")?;
        for part in [self.component, self.subcomponent].into_iter().flatten() {
            write!(out, ".{part}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_reads_back_as_it_was_written() {
        for text in [
            "PID-5",
            "PID-5.1",
            "PID-3[2].4.1",
            "OBX[3]-5",
            "OBX[*]-3[*].1",
            "ZX1-999",
        ] {
            assert_eq!(text.parse::<Path>().unwrap().to_string(), text);
        }
        for text in [
            "",
            "PID",
            "PID-",
            "PID-0",
            "PID-05",
            "PID-1000",
            "PI-5",
            "PIDX-5",
            "PID-5.",
            "PID-5.1.2.3",
            "PID-5[0]",
            "PID-5[2",
            "PID-5[**]",
            "PID[x]-5",
            "PID-+5",
            "ŁÓD-1",
        ] {
            assert_eq!(text.parse::<Path>(), Err(NotAPlace), "{text}");
        }
    }
}
