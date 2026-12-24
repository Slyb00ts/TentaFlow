// ===== File: hl7v2/path.rs - where a value of a message stands =====
//
// `PID-5.1` is the first component of the fifth field, `PID-3[2].4.1` a subcomponent
// of its second repetition, `OBX[3]-5` a field of the third segment of that name.
// What is not said is the first one.

use std::fmt;
use std::str::FromStr;

/// Far above what the standard has; keeps a typing mistake from asking for a
/// message of a million empty fields.
const HIGHEST: usize = 999;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Path {
    pub segment: String,
    /// Which segment of this name; counts from one, like everything here.
    pub occurrence: Option<usize>,
    pub field: usize,
    pub repetition: Option<usize>,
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
fn numbered(text: &str) -> Result<(&str, Option<usize>), NotAPlace> {
    let Some((name, rest)) = text.split_once('[') else {
        return Ok((text, None));
    };
    let index = rest.strip_suffix(']').ok_or(NotAPlace)?;
    Ok((name, Some(number(index)?)))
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
        let index = |number: Option<usize>| number.map_or(String::new(), |at| format!("[{at}]"));
        let (occurrence, repetition) = (index(self.occurrence), index(self.repetition));
        write!(
            out,
            "{}{occurrence}-{}{repetition}",
            self.segment, self.field
        )?;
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
        for text in ["PID-5", "PID-5.1", "PID-3[2].4.1", "OBX[3]-5", "ZX1-999"] {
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
            "PID[x]-5",
            "PID-+5",
            "ŁÓD-1",
        ] {
            assert_eq!(text.parse::<Path>(), Err(NotAPlace), "{text}");
        }
    }
}
