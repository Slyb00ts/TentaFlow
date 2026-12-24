// ===== File: hl7v2/value.rs - reading and changing the values of a message =====
//
// A value is a text, or an object of its parts by number (`{"1": "Nowak", "2": "Anna"}`)
// when it has parts. Asked for one part, a person gets a text; asked for more than that,
// they see there is more and nothing is dropped.

use serde_json::{Map, Value};

use super::letters::Letters;
use super::path::{Path, Which};
use super::problem::{Problem, Rule};
use super::{text, Message, Segment, Separators, HEADER};

/// Of a kind of a message, as MSH-9 names it.
#[derive(Debug, Clone, Copy)]
pub struct Kind<'a> {
    pub code: &'a str,
    pub event: &'a str,
    pub structure: &'a str,
}

impl Message {
    pub fn read(message: &[u8], otherwise: Option<Letters>) -> Result<Self, Problem> {
        let (text, letters) = super::decode(message, otherwise)?;
        Self::of(&text, letters)
    }

    /// A message whose letters were decoded before. MSH-18 still says in which set they
    /// go out.
    pub fn read_text(text: &str) -> Result<Self, Problem> {
        if text.len() > crate::LARGEST {
            return Err(Problem::new("", Rule::TooLarge));
        }
        let text = text.trim_start_matches('\u{FEFF}').trim_ascii_start();
        Self::of(text, super::letters_of(text)?)
    }

    fn of(text: &str, letters: Letters) -> Result<Self, Problem> {
        let (separators, segments) = super::split(text)?;
        let own = |segment: super::RawSegment<'_>| Segment {
            name: segment.name.to_string(),
            fields: segment.fields.into_iter().map(String::from).collect(),
        };
        Ok(Self {
            separators,
            letters,
            segments: segments.into_iter().map(own).collect(),
        })
    }

    /// A message of its own: only a header, in UTF-8. `now` is a time of the standard,
    /// `id` what an answer will name it by.
    pub fn new(version: &str, kind: Kind<'_>, now: &str, id: &str) -> Result<Self, Problem> {
        let mut separators = Separators::USUAL;
        if version >= "2.7" {
            separators.truncation = Some('#');
        }
        let signs = separators.all().into_iter().skip(1).collect();
        let mut message = Self {
            separators,
            letters: Letters::In(encoding_rs::UTF_8),
            segments: vec![Segment {
                name: HEADER.to_string(),
                fields: vec![separators.field.to_string(), signs],
            }],
        };
        let Kind {
            code,
            event,
            structure,
        } = kind;
        for (component, value) in [code, event, structure].into_iter().enumerate() {
            message.put(9, Some(component + 1), value)?;
        }
        for (field, value) in [
            (7, now),
            (10, id),
            (11, "P"),
            (12, version),
            (18, "UNICODE UTF-8"),
        ] {
            message.put(field, None, value)?;
        }
        Ok(message)
    }

    /// Writes a value into the header.
    pub(super) fn put(
        &mut self,
        field: usize,
        component: Option<usize>,
        value: &str,
    ) -> Result<(), Problem> {
        let path = Path {
            segment: HEADER.to_string(),
            occurrence: Which::First,
            field,
            repetition: Which::First,
            component,
            subcomponent: None,
        };
        self.set(&path, &Value::from(value))
    }

    /// The text of the message, every segment ended as the standard says.
    pub fn write(&self) -> String {
        let mut written = String::new();
        for segment in &self.segments {
            written.push_str(&segment.name);
            // The first field of a header is the separator that would stand here.
            let skip = usize::from(segment.name == HEADER);
            for field in &segment.fields[skip..] {
                written.push(self.separators.field);
                written.push_str(field);
            }
            written.push('\r');
        }
        written
    }

    /// The same in the character set of the message.
    pub fn encode(&self) -> Result<Vec<u8>, Problem> {
        self.letters.write(&self.write())
    }

    pub fn separators(&self) -> &Separators {
        &self.separators
    }

    pub fn letters(&self) -> Letters {
        self.letters
    }

    /// Segments by name with their raw fields, in the order they stand.
    pub(super) fn segments(&self) -> impl Iterator<Item = (&str, &[String])> {
        let segments = self.segments.iter();
        segments.map(|segment| (segment.name.as_str(), segment.fields.as_slice()))
    }

    /// The value at `path`. `None` when the message has no such place or nothing stands
    /// there. A path that asks for every segment or repetition gives a list: of segments
    /// one entry each, so lists of two fields go together, with `null` where one has none.
    pub fn get(&self, path: &Path) -> Option<Value> {
        let mut values = self.values(path);
        match (path.occurrence, path.repetition) {
            (_, Which::Every) => Some(values.flatten().collect()),
            (Which::Every, _) => Some(values.map(Option::unwrap_or_default).collect()),
            _ => values.next().flatten(),
        }
    }

    /// The text at a place written out, empty when there is none. Of a value with parts
    /// it is the first one, which is what the standard says an older reader takes.
    pub fn text(&self, place: &str) -> String {
        let mut value = place.parse().ok().and_then(|path| self.get(&path));
        while let Some(Value::Object(mut parts)) = value {
            value = parts.remove("1");
        }
        match value {
            Some(Value::String(text)) => text,
            _ => String::new(),
        }
    }

    fn values<'a>(&'a self, path: &'a Path) -> impl Iterator<Item = Option<Value>> + 'a {
        // The first two fields of a header are signs, not values made of them.
        let is_signs = path.segment == HEADER && path.field <= 2;
        let named = self.segments.iter();
        let named = named.filter(|segment| segment.name == path.segment);
        named
            .enumerate()
            .filter(|(at, _)| path.occurrence.holds(at + 1))
            .map(|(_, segment)| segment.fields.get(path.field - 1))
            .flat_map(move |field| {
                let field = field.map(String::as_str).unwrap_or_default();
                let sign = (!is_signs).then_some(self.separators.repetition);
                let repetitions = field.split(move |c| Some(c) == sign).enumerate();
                repetitions
                    .filter(|(at, _)| path.repetition.holds(at + 1))
                    .map(move |(_, value)| match is_signs {
                        true => Some(Value::from(value)),
                        false => self.part(value, path),
                    })
            })
    }

    fn part(&self, value: &str, path: &Path) -> Option<Value> {
        let Some(component) = path.component else {
            return self.components(value);
        };
        let value = value.split(self.separators.component).nth(component - 1)?;
        match (path.subcomponent, self.separators.subcomponent) {
            (None, _) => self.subcomponents(value),
            (Some(at), Some(sign)) => self.leaf(value.split(sign).nth(at - 1)?),
            (Some(at), None) => (at == 1).then(|| self.leaf(value)).flatten(),
        }
    }

    fn components(&self, value: &str) -> Option<Value> {
        let sign = self.separators.component;
        if value.contains(sign) {
            return numbered(value, sign, |part| self.subcomponents(part));
        }
        match self.subcomponents(value)? {
            // Without this the subcomponents of the only component would look like components.
            Value::Object(only) => Some(Value::Object(Map::from_iter([("1".into(), only.into())]))),
            text => Some(text),
        }
    }

    fn subcomponents(&self, value: &str) -> Option<Value> {
        let sign = self.separators.subcomponent;
        match sign.filter(|sign| value.contains(*sign)) {
            Some(sign) => numbered(value, sign, |part| self.leaf(part)),
            None => self.leaf(value),
        }
    }

    fn leaf(&self, value: &str) -> Option<Value> {
        let text = text::unescape(value, &self.separators, self.letters);
        (!text.is_empty()).then_some(Value::String(text))
    }

    /// Puts a value where `path` says and makes the place when there is none. A field
    /// without a repetition or a component named is replaced whole. A list gives the
    /// repetitions of a field, an object the parts of a value, `null` leaves it empty.
    pub fn set(&mut self, path: &Path, value: &Value) -> Result<(), Problem> {
        let place = path.to_string();
        if path.segment == HEADER && path.field <= 2 {
            return Err(Problem::new(place, Rule::Separators));
        }
        let separators = self.separators;
        let signs = [Some(separators.component), separators.subcomponent];
        let depth =
            usize::from(path.component.is_some()) + usize::from(path.subcomponent.is_some());
        let wrong = || Problem::new(place.clone(), Rule::Format);
        let repetition = path.repetition.only().ok_or_else(wrong)?;
        let write = |value: &Value| join(value, &signs[depth..], &separators, &wrong);
        let is_whole = path.repetition == Which::First && path.component.is_none();
        let written = match value {
            Value::Array(values) if is_whole => {
                let values: Result<Vec<String>, Problem> = values.iter().map(write).collect();
                values?.join(&separators.repetition.to_string())
            }
            value => write(value)?,
        };
        let field = self.field(path)?;
        if is_whole {
            *field = written;
            return Ok(());
        }
        let mut steps = vec![(separators.repetition, repetition)];
        steps.extend(path.component.map(|at| (separators.component, at)));
        if let Some(at) = path.subcomponent {
            steps.push((separators.subcomponent.ok_or_else(wrong)?, at));
        }
        *field = replaced(field, &steps, written);
        Ok(())
    }

    /// The raw text of a field, in a segment that is added when it is the next one.
    fn field(&mut self, path: &Path) -> Result<&mut String, Problem> {
        let wanted = path.occurrence.only();
        let wanted = wanted.ok_or_else(|| Problem::new(path.to_string(), Rule::Format))?;
        let named = self.segments.iter().enumerate();
        let named: Vec<usize> = named
            .filter(|(_, segment)| segment.name == path.segment)
            .map(|(at, _)| at)
            .collect();
        let at = match named.get(wanted - 1) {
            Some(at) => *at,
            None if wanted == named.len() + 1 && path.segment != HEADER => {
                let after = named.last().map_or(self.segments.len(), |last| last + 1);
                self.segments.insert(after, Segment::empty(&path.segment));
                after
            }
            None => return Err(Problem::new(path.to_string(), Rule::SegmentMissing)),
        };
        let fields = &mut self.segments[at].fields;
        if fields.len() < path.field {
            fields.resize(path.field, String::new());
        }
        Ok(&mut fields[path.field - 1])
    }

    /// Adds an empty segment at the end and says which one of its name it is.
    pub fn add(&mut self, name: &str) -> Result<usize, Problem> {
        let name = name.to_ascii_uppercase();
        if !super::path::is_segment_name(&name) || name == HEADER {
            return Err(Problem::new(name, Rule::Segment));
        }
        self.segments.push(Segment::empty(&name));
        Ok(self.count(&name))
    }

    pub fn count(&self, name: &str) -> usize {
        let segments = self.segments.iter();
        segments.filter(|segment| segment.name == name).count()
    }

    /// Takes away the segments of a name; the header stays.
    pub fn remove(&mut self, name: &str) {
        self.segments
            .retain(|segment| segment.name == HEADER || segment.name != name);
    }
}

impl Segment {
    fn empty(name: &str) -> Self {
        Self {
            name: name.to_string(),
            fields: Vec::new(),
        }
    }
}

/// The parts that hold something, by number; `None` when there is nothing between the signs.
fn numbered(value: &str, sign: char, read: impl Fn(&str) -> Option<Value>) -> Option<Value> {
    let parts = value.split(sign).enumerate();
    let parts = parts.filter_map(|(at, part)| Some(((at + 1).to_string(), read(part)?)));
    let parts: Map<String, Value> = parts.collect();
    (!parts.is_empty()).then_some(Value::Object(parts))
}

/// `text` with one part of it changed: `steps` say what it is cut with and which piece
/// to take, from the outside in.
fn replaced(text: &str, steps: &[(char, usize)], value: String) -> String {
    let Some(((sign, at), inner)) = steps.split_first() else {
        return value;
    };
    let mut parts: Vec<String> = text.split(*sign).map(String::from).collect();
    if parts.len() < *at {
        parts.resize(*at, String::new());
    }
    parts[at - 1] = replaced(&parts[at - 1], inner, value);
    parts.join(&sign.to_string())
}

/// A value as it stands in a message. `signs` are those its parts may still use.
fn join(
    value: &Value,
    signs: &[Option<char>],
    separators: &Separators,
    wrong: &impl Fn() -> Problem,
) -> Result<String, Problem> {
    let parts = match value {
        Value::Null => return Ok(String::new()),
        Value::String(plain) => return text::escape(plain, separators),
        Value::Number(number) => return text::escape(&number.to_string(), separators),
        Value::Bool(yes) => return Ok(if *yes { "Y" } else { "N" }.to_string()),
        Value::Array(_) => return Err(wrong()),
        Value::Object(parts) => parts,
    };
    let (Some(sign), inner) = signs.split_first().ok_or_else(wrong)? else {
        return Err(wrong());
    };
    let mut written: Vec<String> = Vec::new();
    for (number, part) in parts {
        let at = number.parse().ok().filter(|at| (1..=999).contains(at));
        let at: usize = at.ok_or_else(wrong)?;
        if written.len() < at {
            written.resize(at, String::new());
        }
        written[at - 1] = join(part, inner, separators, wrong)?;
    }
    Ok(written.join(&sign.to_string()))
}
