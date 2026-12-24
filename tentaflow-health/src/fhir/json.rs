// ===== File: fhir/json.rs - JSON with its numbers as they were written =====
//
// 1.50 in a result of a laboratory says more than 1.5, so a number stays a text here.
// The usual reader of this program turns it into a binary fraction.

use super::problem::{Problem, Rule};
use crate::{DEEPEST, MOST_ELEMENTS};

#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(Box<str>),
    Text(Box<str>),
    List(Vec<Json>),
    Object(Vec<(Box<str>, Json)>),
}

pub fn read(text: &str) -> Result<Json, Problem> {
    let mut reader = Reader {
        rest: text.trim_start_matches('\u{feff}'),
        left: MOST_ELEMENTS,
    };
    let read = reader.value(0)?;
    reader.skip();
    if reader.rest.is_empty() {
        Ok(read)
    } else {
        Err(wrong())
    }
}

fn wrong() -> Problem {
    Problem::new("", Rule::NotJson)
}

struct Reader<'a> {
    rest: &'a str,
    left: usize,
}

impl<'a> Reader<'a> {
    fn skip(&mut self) {
        self.rest = self.rest.trim_start_matches([' ', '\t', '\r', '\n']);
    }

    fn takes(&mut self, sign: char) -> bool {
        self.skip();
        let after = self.rest.strip_prefix(sign);
        self.rest = after.unwrap_or(self.rest);
        after.is_some()
    }

    fn wants(&mut self, sign: char) -> Result<(), Problem> {
        self.takes(sign).then_some(()).ok_or_else(wrong)
    }

    fn cut(&mut self, end: usize) -> &'a str {
        let (cut, rest) = self.rest.split_at(end);
        self.rest = rest;
        cut
    }

    fn value(&mut self, depth: usize) -> Result<Json, Problem> {
        self.left = self
            .left
            .checked_sub(1)
            .filter(|_| depth <= DEEPEST)
            .ok_or_else(|| Problem::new("", Rule::TooLarge))?;
        self.skip();
        for (word, value) in [
            ("null", Json::Null),
            ("true", Json::Bool(true)),
            ("false", Json::Bool(false)),
        ] {
            if let Some(rest) = self.rest.strip_prefix(word) {
                self.rest = rest;
                return Ok(value);
            }
        }
        match self.rest.bytes().next().ok_or_else(wrong)? {
            b'"' => self.text().map(Json::Text),
            b'[' => self.list(depth),
            b'{' => self.object(depth),
            _ => self.number(),
        }
    }

    fn number(&mut self) -> Result<Json, Problem> {
        let is_in = |c: char| c.is_ascii_digit() || matches!(c, '-' | '+' | '.' | 'e' | 'E');
        let end = self.rest.find(|c| !is_in(c)).unwrap_or(self.rest.len());
        let number = self.cut(end);
        let is_one = is_a_number(number);
        is_one
            .then(|| Json::Number(number.into()))
            .ok_or_else(wrong)
    }

    fn text(&mut self) -> Result<Box<str>, Problem> {
        let mut is_escaped = false;
        let end = self.rest.bytes().skip(1).position(|byte| {
            let ends = byte == b'"' && !is_escaped;
            is_escaped = byte == b'\\' && !is_escaped;
            ends
        });
        let quoted = self.cut(end.ok_or_else(wrong)? + 2);
        serde_json::from_str(quoted).map_err(|_| wrong())
    }

    fn list(&mut self, depth: usize) -> Result<Json, Problem> {
        self.wants('[')?;
        let mut items = Vec::new();
        if self.takes(']') {
            return Ok(Json::List(items));
        }
        loop {
            items.push(self.value(depth + 1)?);
            if self.takes(']') {
                return Ok(Json::List(items));
            }
            self.wants(',')?;
        }
    }

    fn object(&mut self, depth: usize) -> Result<Json, Problem> {
        self.wants('{')?;
        let mut entries = Vec::new();
        if self.takes('}') {
            return Ok(Json::Object(entries));
        }
        loop {
            self.skip();
            if !self.rest.starts_with('"') {
                return Err(wrong());
            }
            let name = self.text()?;
            self.wants(':')?;
            entries.push((name, self.value(depth + 1)?));
            if self.takes('}') {
                return Ok(Json::Object(entries));
            }
            self.wants(',')?;
        }
    }
}

/// A number as JSON and FHIR write it, of any length.
pub(super) fn is_a_number(text: &str) -> bool {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let text = text.strip_prefix('-').unwrap_or(text);
    let (text, power) = match text.split_once(['e', 'E']) {
        Some((text, power)) => (text, Some(power.strip_prefix(['+', '-']).unwrap_or(power))),
        None => (text, None),
    };
    let (whole, part) = match text.split_once('.') {
        Some((whole, part)) => (whole, Some(part)),
        None => (text, None),
    };
    digits(whole)
        && (whole == "0" || !whole.starts_with('0'))
        && part.is_none_or(digits)
        && power.is_none_or(digits)
}

/// Writes a text between quotes.
pub(super) fn write_text(text: &str, out: &mut String) {
    out.push('"');
    for letter in text.chars() {
        match letter {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            control if control < ' ' => out.push_str(&format!("\\u{:04x}", control as u32)),
            _ => out.push(letter),
        }
    }
    out.push('"');
}
