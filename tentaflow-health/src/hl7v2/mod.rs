// ===== File: hl7v2/mod.rs - HL7 v2 messages in the form with separators (ER7) =====
//
// A message keeps the text of every field as it came. A value is taken apart and
// unescaped only when somebody reads it, and only the field somebody changes is
// written anew, so what nobody touched goes on exactly as it was.

mod answer;
mod check;
mod definitions;
mod letters;
mod path;
mod problem;
mod text;
mod value;

pub use answer::{answer, refuse_unread, Accepted};
pub use check::check;
pub use definitions::{Definitions, ValueKind, VERSIONS};
pub use letters::Letters;
pub use path::{NotAPlace, Path};
pub use problem::{Problem, Rule};
pub use value::Kind;

/// A message of separators alone would take many times its size in memory.
const MOST_FIELDS: usize = 1_000_000;

const HEADER: &str = "MSH";

/// The signs a message is cut with. MSH-1 gives the first one, MSH-2 the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Separators {
    pub field: char,
    pub component: char,
    pub repetition: char,
    pub escape: Option<char>,
    pub subcomponent: Option<char>,
    /// Marks a value that was cut short, since version 2.7.
    pub truncation: Option<char>,
}

impl Separators {
    pub const USUAL: Self = Self {
        field: '|',
        component: '^',
        repetition: '~',
        escape: Some('\\'),
        subcomponent: Some('&'),
        truncation: None,
    };

    fn of(header: &str) -> Result<Self, Problem> {
        let wrong = || Problem::new("MSH-2", Rule::Separators);
        let field = header.chars().nth(3).ok_or_else(wrong)?;
        let after = &header[HEADER.len() + field.len_utf8()..];
        let mut others = after.split(field).next().unwrap_or_default().chars();
        let read = Self {
            field,
            component: others.next().ok_or_else(wrong)?,
            repetition: others.next().ok_or_else(wrong)?,
            escape: others.next(),
            subcomponent: others.next(),
            truncation: others.next(),
        };
        let all = read.all();
        let is_repeated = |(at, sign): (usize, &char)| all[..at].contains(sign);
        let is_a_sign = |sign: &char| !sign.is_alphanumeric() && !sign.is_control() && *sign != ' ';
        if others.next().is_some()
            || !all.iter().all(is_a_sign)
            || all.iter().enumerate().any(is_repeated)
        {
            return Err(wrong());
        }
        Ok(read)
    }

    /// Every sign that is not plain text in this message.
    pub fn all(&self) -> Vec<char> {
        let always = [self.field, self.component, self.repetition];
        let some = [self.escape, self.subcomponent, self.truncation];
        always
            .into_iter()
            .chain(some.into_iter().flatten())
            .collect()
    }
}

/// A segment as it stands in the text. `fields[0]` is field 1: in MSH that is the
/// separator itself, and MSH-2 the other signs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawSegment<'a> {
    pub name: &'a str,
    pub fields: Vec<&'a str>,
}

/// The text of a message as its sender's character set says.
pub fn decode(message: &[u8], otherwise: Option<Letters>) -> Result<(String, Letters), Problem> {
    if message.len() > crate::LARGEST {
        return Err(Problem::new("", Rule::TooLarge));
    }
    let message = message.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(message);
    let message = message.trim_ascii_start();
    if !message.starts_with(HEADER.as_bytes()) {
        return Err(Problem::new("", Rule::NotAMessage));
    }
    letters::named_in(message)?.read(message, otherwise)
}

/// Cuts a message into segments. The standard ends each with a carriage return; many
/// systems send a line feed, or both.
pub fn split(text: &str) -> Result<(Separators, Vec<RawSegment<'_>>), Problem> {
    let text = text.trim_start_matches(['\r', '\n']);
    if !text.starts_with(HEADER) {
        return Err(Problem::new("", Rule::NotAMessage));
    }
    let separators = Separators::of(text.split(['\r', '\n']).next().unwrap_or_default())?;
    let mut left = MOST_FIELDS;
    let mut segments = Vec::new();
    for line in text.split(['\r', '\n']).filter(|line| !line.is_empty()) {
        let wrong = || Problem::new(format!("#{}", segments.len() + 1), Rule::Segment);
        let (name, rest) = line.split_at_checked(3).ok_or_else(wrong)?;
        if !path::is_segment_name(name) {
            return Err(wrong());
        }
        let mut fields = Vec::new();
        if name == HEADER {
            fields.push(&rest[..rest.chars().next().map_or(0, char::len_utf8)]);
        }
        if !rest.is_empty() {
            let rest = rest.strip_prefix(separators.field).ok_or_else(wrong)?;
            fields.extend(rest.split(separators.field).take(left + 1));
        }
        left = left
            .checked_sub(fields.len() + 1)
            .ok_or_else(|| Problem::new("", Rule::TooLarge))?;
        segments.push(RawSegment { name, fields });
    }
    Ok((separators, segments))
}

/// The messages of a file. A file may hold one, several, or several inside the headers
/// and trailers of a batch.
pub fn messages_of(file: &str) -> Vec<&str> {
    let mut messages = Vec::new();
    let mut open = None;
    let mut at = 0;
    for line in file.split_inclusive(['\r', '\n']) {
        let name = line.get(..3).unwrap_or_default();
        if [HEADER, "FHS", "BHS", "BTS", "FTS"].contains(&name) {
            messages.extend(open.take().map(|from| &file[from..at]));
            open = (name == HEADER).then_some(at);
        }
        at += line.len();
    }
    messages.extend(open.map(|from| &file[from..]));
    messages
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Segment {
    name: String,
    fields: Vec<String>,
}

/// A message that can be read and changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    separators: Separators,
    letters: Letters,
    segments: Vec<Segment>,
}
