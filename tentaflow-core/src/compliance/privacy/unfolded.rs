// ============ File: unfolded.rs - Read the text of a JSON record without its escapes, and find in the record what was found in that text. ============

use super::inspection::replaced;
use crate::compliance::governance::{Error, Result};
use regex::Regex;
use serde::de::IgnoredAny;
use std::ops::Range;
use std::sync::LazyLock;
use tentaflow_privacy::{ProtectedText, Replacement};

/// A character, and where that which is written for it ends in the raw text.
type Sign = (char, usize);

/// Records inside the texts of a record, such as the answer of an MCP tool, are read this deep.
const DEPTH: usize = 8;
/// How often a text that is only a part of a record is read again without its escapes.
const READINGS: usize = 3;

static ESCAPE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\\(?:["\\/bfnrt]|u[0-9A-Fa-f]{4})"#).unwrap());
/// A cut record, lines of records, or a record with words around it.
static PART: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^\s*(?:"|[\[{]\s*["\[{])|"\s*:"#).unwrap());
/// A key that a program wrote. Neither a name nor an address or a number looks so.
static FIELD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\p{Ll}_$@][\p{L}\p{N}_.$-]*$").unwrap());

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Key,
    Text,
    Number,
}

/// A key or a value, the only places of a record that can be changed and leave it a record.
struct Cell {
    place: Range<usize>,
    kind: Kind,
    depth: usize,
}

/// An escape: where its character ends in the unfolded text, and where it stands in the raw one.
struct Turn {
    end: usize,
    raw: Range<usize>,
}

/// A part of a record that something found in its text covers.
struct Piece {
    place: Range<usize>,
    /// The quotation marks that make a text of a number, as they are written at this place.
    quotes: String,
}

/// JSON as it is read and not as it is written. The detector took the `n` of an escaped line end
/// for a part of the name behind it, and let the name go to the model.
#[derive(Default)]
pub(super) struct Unfolded {
    pub text: String,
    turns: Vec<Turn>,
    cells: Vec<Cell>,
    /// For every text and number that is a value, in order, whether it is read as a record.
    records: Vec<bool>,
}

fn is_record(text: &str) -> bool {
    text.trim_start().starts_with(['{', '[', '"'])
        && serde_json::from_str::<IgnoredAny>(text).is_ok()
}

fn signs(text: &str) -> Vec<Sign> {
    text.char_indices()
        .map(|(at, c)| (c, at + c.len_utf8()))
        .collect()
}

/// The UTF-16 unit that `\uXXXX` at the start of `signs` stands for.
fn unit(signs: &[Sign]) -> Option<u32> {
    let mut signs = signs.iter().map(|(c, _)| *c);
    if (signs.next(), signs.next()) != (Some('\\'), Some('u')) {
        return None;
    }
    (0..4).try_fold(0, |unit, _| Some(unit * 16 + signs.next()?.to_digit(16)?))
}

/// The first character of a text of JSON, and how many signs are written for it.
fn first(signs: &[Sign]) -> (char, usize) {
    let c = signs[0].0;
    let kind = signs.get(1).filter(|_| c == '\\').map(|(kind, _)| *kind);
    let (read, length) = match kind {
        Some('n') => ('\n', 2),
        Some('r') => ('\r', 2),
        Some('t') => ('\t', 2),
        Some('b' | 'f') => (' ', 2),
        Some(kind @ ('"' | '\\' | '/')) => (kind, 2),
        Some('u') => match unit(signs) {
            Some(high @ 0xD800..=0xDBFF) => {
                let low = unit(&signs[6..]).filter(|low| (0xDC00..=0xDFFF).contains(low));
                let whole = low.map(|low| 0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00));
                whole
                    .and_then(char::from_u32)
                    .map_or((' ', 6), |whole| (whole, 12))
            }
            Some(unit) => (char::from_u32(unit).unwrap_or(' '), 6),
            None => (c, 1),
        },
        _ => (c, 1),
    };
    // A colour of a terminal, written as an escape, is no reason to call the text unreadable.
    let unreadable = (read.is_control() && !read.is_whitespace()) || read == '\u{fffd}';
    if length > 1 && unreadable {
        (' ', length)
    } else {
        (read, length)
    }
}

/// `text` as it is written inside `depth` texts of JSON.
fn written(text: &str, depth: usize) -> String {
    (0..depth).fold(text.to_owned(), |text, _| {
        let quoted = serde_json::Value::from(text).to_string();
        quoted[1..quoted.len() - 1].to_owned()
    })
}

impl Unfolded {
    /// Reads a whole record. `None` when `text` is none.
    pub(super) fn record(text: &str) -> Option<Self> {
        Self::read(text, None)
    }

    /// Reads a record. A text that was none in `like`, which it was made from, is none now: a
    /// name in quotation marks could become one when a marker takes its place.
    fn read(text: &str, like: Option<&Self>) -> Option<Self> {
        if !is_record(text) {
            return None;
        }
        let mut record = Self::default();
        record.unfold(&signs(text), 0, like);
        Some(record)
    }

    /// Reads a text that holds parts of records, once for every record that may be written inside
    /// another one. Empty for any other text.
    pub(super) fn parts(text: &str) -> Vec<Self> {
        let mut readings = Vec::new();
        if !PART.is_match(text) || !ESCAPE.is_match(text) {
            return readings;
        }
        let mut signs = signs(text);
        while readings.len() < READINGS {
            let mut read = Vec::with_capacity(signs.len());
            let mut at = 0;
            while at < signs.len() {
                let (c, length) = first(&signs[at..]);
                at += length;
                read.push((c, signs[at - 1].1));
            }
            if read.len() == signs.len() {
                break;
            }
            let mut reading = Self::default();
            read.iter().for_each(|sign| reading.push(*sign));
            readings.push(reading);
            signs = read;
        }
        readings
    }

    fn push(&mut self, (c, raw): Sign) {
        let start = self.raw_at(self.text.len());
        self.text.push(c);
        if start + c.len_utf8() != raw {
            self.turns.push(Turn {
                end: self.text.len(),
                raw: start..raw,
            });
        }
    }

    fn cell(&mut self, signs: &[Sign], kind: Kind, depth: usize) {
        let start = self.text.len();
        signs.iter().for_each(|sign| self.push(*sign));
        self.cells.push(Cell {
            place: start..self.text.len(),
            kind,
            depth,
        });
    }

    fn unfold(&mut self, signs: &[Sign], depth: usize, like: Option<&Self>) {
        let mut at = 0;
        while let Some(&(c, _)) = signs.get(at) {
            if c == '"' {
                self.push(signs[at]);
                at += 1;
                let mut inner = Vec::new();
                while signs.get(at).is_some_and(|(c, _)| *c != '"') {
                    let (c, length) = first(&signs[at..]);
                    at += length;
                    inner.push((c, signs[at - 1].1));
                }
                let after = signs[at..].iter().skip(1).map(|(c, _)| *c);
                let key = after.skip_while(char::is_ascii_whitespace).next() == Some(':');
                let text: String = inner.iter().map(|(c, _)| *c).collect();
                if key {
                    self.cell(&inner, Kind::Key, depth);
                } else {
                    let was = like.and_then(|like| like.records.get(self.records.len()));
                    let nested = was != Some(&false) && depth < DEPTH && is_record(&text);
                    self.records.push(nested);
                    if nested {
                        self.unfold(&inner, depth + 1, like);
                    } else {
                        self.cell(&inner, Kind::Text, depth);
                    }
                }
                if let Some(closing) = signs.get(at) {
                    self.push(*closing);
                    at += 1;
                }
            } else if c == '-' || c.is_ascii_digit() {
                let length = signs[at..]
                    .iter()
                    .take_while(|(c, _)| c.is_ascii_digit() || "+-.eE".contains(*c))
                    .count();
                self.records.push(false);
                self.cell(&signs[at..at + length], Kind::Number, depth);
                at += length;
            } else {
                self.push(signs[at]);
                at += 1;
            }
        }
    }

    /// Where a place between two characters of the unfolded text is in the raw one.
    fn raw_at(&self, at: usize) -> usize {
        let turned = self.turns.partition_point(|turn| turn.end <= at);
        match turned.checked_sub(1).map(|last| &self.turns[last]) {
            Some(turn) => turn.raw.end + at - turn.end,
            None => at,
        }
    }

    pub(super) fn raw(&self, place: Range<usize>) -> Range<usize> {
        self.raw_at(place.start)..self.raw_at(place.end)
    }

    /// `raw`, a place in the raw text, without the escapes that it covers only in part.
    pub(super) fn whole(&self, raw: Range<usize>) -> Range<usize> {
        let split = |at: usize| {
            let turned = self.turns.partition_point(|turn| turn.raw.end <= at);
            self.turns.get(turned).filter(|turn| turn.raw.start < at)
        };
        let start = split(raw.start).map_or(raw.start, |turn| turn.raw.end);
        let end = split(raw.end).map_or(raw.end, |turn| turn.raw.start);
        start..end.max(start)
    }

    /// `text`, of which this is the record, with `found`, in order and apart, hidden in its keys
    /// and values and in nothing that makes it a record. `mark` gives the marker for a part of a
    /// finding, which is hidden the way its second argument is.
    pub(super) fn hide(
        &self,
        text: &str,
        found: Vec<Replacement>,
        mut mark: impl FnMut(&str, &str) -> Result<String>,
    ) -> Result<ProtectedText> {
        let mut items: Vec<Replacement> = Vec::new();
        for item in found {
            for piece in self.pieces(item.start..item.end) {
                let raw = self.raw(piece.place.clone());
                // Two findings in one number hide it once.
                if items.last().is_some_and(|last| raw.start < last.end) {
                    continue;
                }
                let marker = if piece.place == (item.start..item.end) {
                    item.marker.clone()
                } else {
                    mark(&self.text[piece.place], &item.marker)?
                };
                items.push(Replacement {
                    start: raw.start,
                    end: raw.end,
                    marker: format!("{0}{marker}{0}", piece.quotes),
                });
            }
        }
        let output = replaced(text, items);
        match Self::read(&output.text, Some(self)) {
            Some(left) if left.is_like(self) => Ok(output),
            _ => Err(Error::Review("schema_mismatch")),
        }
    }

    /// The keys and values that `found` covers. What stands between them is the record's own, and
    /// so is a field name with data on both sides of it.
    fn pieces(&self, found: Range<usize>) -> Vec<Piece> {
        let says = |place: Range<usize>| {
            let words = self.text.get(place);
            words.is_some_and(|words| words.contains(char::is_alphanumeric))
        };
        let start = self
            .cells
            .partition_point(|cell| cell.place.end <= found.start);
        self.cells[start..]
            .iter()
            .take_while(|cell| cell.place.start < found.end)
            .filter_map(|cell| {
                let inside = found.start.max(cell.place.start)..found.end.min(cell.place.end);
                let own = cell.kind == Kind::Key
                    && says(found.start..cell.place.start)
                    && says(cell.place.end..found.end)
                    && FIELD.is_match(&self.text[cell.place.clone()]);
                if own || (inside != found && !says(inside.clone())) {
                    return None;
                }
                Some(if cell.kind == Kind::Number {
                    Piece {
                        place: cell.place.clone(),
                        quotes: written("\"", cell.depth),
                    }
                } else {
                    Piece {
                        place: inside,
                        quotes: String::new(),
                    }
                })
            })
            .collect()
    }

    /// Whether `self` is `other` with nothing changed but the words of its keys and values.
    fn is_like(&self, other: &Self) -> bool {
        let same = |(one, other): (&Cell, &Cell)| {
            one.depth == other.depth
                && (one.kind == other.kind || (one.kind, other.kind) == (Kind::Text, Kind::Number))
        };
        self.cells.len() == other.cells.len() && self.cells.iter().zip(&other.cells).all(same)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// `text` with every `data` that can be read in it hidden, as if the detector found it.
    fn hidden(text: &str, data: &[&str]) -> Result<String> {
        let record = Unfolded::record(text).expect("a record");
        let mut found: Vec<_> = data
            .iter()
            .flat_map(|data| record.text.match_indices(data))
            .map(|(start, data)| Replacement {
                start,
                end: start + data.len(),
                marker: "<whole>".into(),
            })
            .collect();
        found.sort_by_key(|item| item.start);
        let output = record.hide(text, found, |part, _| Ok(format!("<{}>", part.len())))?;
        Ok(output.text)
    }

    /// The answer of a search went to the model with the names in it, and was JSON no more.
    #[test]
    fn data_behind_an_escape_is_hidden_whole_and_the_record_stays_one() {
        let row = |snippet: &str| {
            json!({"handle": "project:1", "score": 0.016129031777381897, "file_id": null,
                   "snippet": snippet, "ref": "F6"})
        };
        let snippet = "Imię i nazwisko\nLéo Delacroix\nE-mail\nleo@example.com\n\t\"1 z 2\"";
        let data = ["Léo Delacroix", "leo@example.com"];
        let left = data.iter().fold(snippet.to_owned(), |left, data| {
            left.replace(data, "<whole>")
        });
        let text = row(snippet).to_string();
        assert_eq!(hidden(&text, &data).unwrap(), row(&left).to_string());

        // Every other way to write the same record, and a record in the text of another one.
        let ascii = text.replace('é', "\\u00e9").replace('@', "\\u0040");
        let ascii = hidden(&ascii.replace("leo", "\\u006ceo"), &data).unwrap();
        let read = |text: &str| serde_json::from_str::<Value>(text).unwrap();
        assert_eq!(read(&ascii), read(&row(&left).to_string()));
        let nested = |row: Value| json!({"content": [{"text": row.to_string()}]}).to_string();
        let within = hidden(&nested(row(snippet)), &data).unwrap();
        assert_eq!(within, nested(row(&left)));
        let pair = json!(["\u{1f464} Jan", "Jan \u{1f464}"]).to_string();
        let pair = pair.replace('\u{1f464}', "\\ud83d\\udc64");
        let left = pair.replace("Jan", "<whole>");
        assert_eq!(hidden(&pair, &["Jan"]).unwrap(), left);
    }

    #[test]
    fn a_finding_over_several_fields_or_in_a_number_leaves_a_record() {
        let text = r#"{"a":"Jan","ref":"Nowak","Ola Lis":[48123456789,true]}"#;
        assert_eq!(
            hidden(text, &[r#"Jan","ref":"Nowak"#, r#"Ola Lis":[4812"#]).unwrap(),
            r#"{"a":"<3>","ref":"<5>","<7>":["<11>",true]}"#
        );
        // Quotation marks are no data, and do not make a name of a person a field.
        assert_eq!(
            hidden(r#"{"tereza":1}"#, &[r#""tereza":"#]).unwrap(),
            r#"{"<6>":1}"#
        );
        let phone = json!([json!({"tel": 48123456789_u64}).to_string()]).to_string();
        assert_eq!(
            hidden(&phone, &["48123456789"]).unwrap(),
            json!([json!({"tel": "<whole>"}).to_string()]).to_string()
        );

        // A name in quotation marks is no record, and its marker is none either.
        let quoted = json!(["\"Jan \"Lis\" Nowak\""]).to_string();
        assert_eq!(
            hidden(&quoted, &[r#"Jan "Lis" Nowak"#]).unwrap(),
            json!(["\"<whole>\""]).to_string()
        );

        // What would not stay a record is refused.
        let record = Unfolded::record(text).unwrap();
        let found = Replacement {
            start: 6,
            end: 9,
            marker: "\"".into(),
        };
        let broken = record.hide(text, vec![found], |_, _| Ok(String::new()));
        assert!(matches!(broken, Err(Error::Review("schema_mismatch"))));
    }

    /// A long answer is cut in its middle, and is a record no more.
    #[test]
    fn a_part_of_a_record_is_read_without_its_escapes_too() {
        const NAME: &str = "Łucja Nowak";
        let cut = format!(r#"{{"hits":[{{"snippet":"a\n{NAME}\nb \u0141ucja Nowak"#);
        let nested = format!(r#"{{"text":"{{\"snippet\":\"a\\n{NAME}\\nb"#);
        for (text, written) in [(&cut, r"\u0141ucja Nowak"), (&nested, NAME)] {
            let parts = Unfolded::parts(text);
            let deepest = parts.last().unwrap();
            assert!(deepest.text.contains(&format!("a\n{NAME}\nb")));
            let (at, name) = deepest.text.rmatch_indices(NAME).next().unwrap();
            let raw = deepest.raw(at..at + name.len());
            assert_eq!(&text[raw], written);
            // The detector takes the letter of the escape for the first one of the name.
            let place = text.find(NAME).unwrap();
            let end = place + NAME.len();
            assert_eq!(deepest.whole(place - 1..end), place..end);
        }
        for text in [r"C:\nowy \u0141", r"$\nu$ \begin{x}", "{} zwykły tekst", ""] {
            assert!(Unfolded::parts(text).is_empty(), "{text}");
        }
    }
}
