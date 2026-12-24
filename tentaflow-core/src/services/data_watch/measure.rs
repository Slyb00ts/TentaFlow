// ===== File: services/data_watch/measure.rs - how much data came, and in what columns =====
//
// Counts rows, columns and what is empty in them. Values are only looked at: nothing of
// them leaves this file but how many there were and what kind they were of.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A table wider than this is watched by its first columns.
const MOST_COLUMNS: usize = 500;
/// So many rows of a text say whether it is a table.
const ROWS_OF_PROOF: usize = 20;

/// What the values of a column look like. The names are kept in the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Number,
    Flag,
    /// `2026-12-24`, with or without the time.
    DateYmd,
    /// `24.12.2026`
    DateDots,
    /// `24/12/2026`
    DateSlashes,
    /// Anything else, and a column of more than one kind.
    Text,
    List,
    Object,
}

impl Kind {
    /// As it is kept, and the key of its name in `alerts/words`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Number => "number",
            Self::Flag => "flag",
            Self::DateYmd => "date_ymd",
            Self::DateDots => "date_dots",
            Self::DateSlashes => "date_slashes",
            Self::Text => "text",
            Self::List => "list",
            Self::Object => "object",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Column {
    pub name: String,
    /// `None` when no row has a value there.
    pub kind: Option<Kind>,
    pub empty: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Measured {
    /// `None` for a file without rows, such as a picture.
    pub rows: Option<u64>,
    pub empty_rows: u64,
    pub size: u64,
    pub columns: Vec<Column>,
}

struct Seen {
    name: String,
    kind: Option<Kind>,
    /// Rows with a value there.
    values: u64,
}

#[derive(Default)]
struct Counter {
    rows: u64,
    empty_rows: u64,
    columns: Vec<Seen>,
    at: HashMap<String, usize>,
}

impl Counter {
    fn column(&mut self, name: &str) -> Option<&mut Seen> {
        let at = match self.at.get(name) {
            Some(at) => *at,
            None if self.columns.len() >= MOST_COLUMNS => return None,
            None => {
                self.columns.push(Seen {
                    name: name.to_string(),
                    kind: None,
                    values: 0,
                });
                self.at.insert(name.to_string(), self.columns.len() - 1);
                self.columns.len() - 1
            }
        };
        self.columns.get_mut(at)
    }

    /// One row; `None` stands for an empty field, whose column is there all the same.
    fn row<'a>(&mut self, fields: impl Iterator<Item = (&'a str, Option<Kind>)>) {
        let mut is_empty = true;
        for (name, kind) in fields {
            is_empty &= kind.is_none();
            let (Some(column), Some(kind)) = (self.column(name), kind) else {
                continue;
            };
            column.values += 1;
            column.kind = Some(match column.kind {
                Some(known) if known != kind => Kind::Text,
                _ => kind,
            });
        }
        self.rows += 1;
        self.empty_rows += u64::from(is_empty);
    }

    fn done(self, size: u64) -> Measured {
        let rows = self.rows;
        let columns = self.columns.into_iter().map(|seen| Column {
            name: seen.name,
            kind: seen.kind,
            empty: rows - seen.values,
        });
        Measured {
            rows: Some(rows),
            empty_rows: self.empty_rows,
            size,
            columns: columns.collect(),
        }
    }
}

/// The kind of a value, `None` for an empty one.
fn kind_of(value: &Value) -> Option<Kind> {
    match value {
        Value::Null => None,
        Value::Bool(_) => Some(Kind::Flag),
        Value::Number(_) => Some(Kind::Number),
        Value::String(text) => kind_of_text(text),
        Value::Array(items) => (!items.is_empty()).then_some(Kind::List),
        Value::Object(fields) => (!fields.is_empty()).then_some(Kind::Object),
    }
}

fn kind_of_text(text: &str) -> Option<Kind> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let day = text.split([' ', 'T']).next().unwrap_or_default();
    let is_date = |mark: char, lengths: [&[usize]; 3]| {
        let parts: Vec<_> = day.split(mark).collect();
        parts.len() == 3
            && parts.iter().zip(lengths).all(|(part, lengths)| {
                lengths.contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit())
            })
    };
    let kind = if is_date('-', [&[4], &[2], &[2]]) {
        Kind::DateYmd
    } else if is_date('.', [&[1, 2], &[1, 2], &[4]]) {
        Kind::DateDots
    } else if is_date('/', [&[1, 2], &[1, 2], &[4]]) {
        Kind::DateSlashes
    } else if is_number(text) {
        Kind::Number
    } else if ["true", "false"].contains(&text.to_ascii_lowercase().as_str()) {
        Kind::Flag
    } else {
        Kind::Text
    };
    Some(kind)
}

/// `12`, `-3.5`, `3,5`, `1e-6`. `NaN` and `inf`, which a parser would take, are words here.
fn is_number(text: &str) -> bool {
    text.bytes()
        .all(|b| b.is_ascii_digit() || b"+-.,eE".contains(&b))
        && text.bytes().any(|b| b.is_ascii_digit())
        && text.replacen(',', ".", 1).parse::<f64>().is_ok()
}

/// Rows of a document: the items of a list. An object with one list in it is the envelope
/// many systems put around their rows; any other value is one row.
pub fn rows_of(value: &Value) -> &[Value] {
    match value {
        Value::Null => &[],
        Value::Array(rows) => rows,
        Value::Object(fields) => {
            let mut lists = fields.values().filter_map(Value::as_array);
            match (lists.next(), lists.next()) {
                (Some(rows), None) => rows,
                _ => std::slice::from_ref(value),
            }
        }
        _ => std::slice::from_ref(value),
    }
}

pub fn document(value: &Value, size: u64) -> Measured {
    let mut counter = Counter::default();
    for row in rows_of(value) {
        match row {
            Value::Object(fields) => {
                counter.row(fields.iter().map(|(name, v)| (name.as_str(), kind_of(v))));
            }
            other => {
                // A list without names has nothing to call a column.
                counter.rows += 1;
                counter.empty_rows += u64::from(kind_of(other).is_none());
            }
        }
    }
    counter.done(size)
}

/// Rows of a text: JSON, a document in every line, a table with a separator, or lines.
pub fn text(text: &str) -> Measured {
    let size = text.len() as u64;
    let trimmed = text.trim_start_matches('\u{feff}').trim();
    if trimmed.starts_with(['[', '{']) {
        if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
            return document(&value, size);
        }
        let lines = trimmed.lines().filter(|line| !line.trim().is_empty());
        let rows: Result<Vec<Value>, _> = lines.map(serde_json::from_str).collect();
        if let Ok(rows) = rows {
            return document(&Value::Array(rows), size);
        }
    }
    if let Some(mark) = separator(trimmed) {
        return table(trimmed, mark, size);
    }
    let lines = trimmed.lines().filter(|line| !line.trim().is_empty());
    Measured {
        rows: Some(lines.count() as u64),
        size,
        ..Measured::default()
    }
}

fn reader(text: &str, mark: u8) -> csv::Reader<&[u8]> {
    csv::ReaderBuilder::new()
        .delimiter(mark)
        .flexible(true)
        .from_reader(text.as_bytes())
}

/// The mark between the fields when the text is a table: most rows have as many fields as
/// the first one. A sentence with a comma in it is no table.
fn separator(text: &str) -> Option<u8> {
    let first = text.lines().next()?;
    let mark = *b";,\t|"
        .iter()
        .max_by_key(|mark| first.bytes().filter(|b| b == *mark).count())?;
    let mut reader = reader(text, mark);
    let names = reader.headers().ok()?.clone();
    if names.len() < 2 || names.iter().any(|name| name.trim().is_empty()) {
        return None;
    }
    let (mut same, mut all) = (0, 0);
    for row in reader.records().take(ROWS_OF_PROOF) {
        all += 1;
        same += usize::from(row.is_ok_and(|row| row.len() == names.len()));
    }
    // Names without rows are a table when they look like names, not like a sentence.
    let is_table = match all {
        0 => names.iter().all(|name| name.trim().split(' ').count() <= 3) && !first.ends_with('.'),
        _ => same * 2 > all,
    };
    is_table.then_some(mark)
}

fn table(text: &str, mark: u8, size: u64) -> Measured {
    let mut reader = reader(text, mark);
    let names = unique(reader.headers().ok());
    let mut counter = Counter::default();
    for name in &names {
        counter.column(name);
    }
    for row in reader.records().filter_map(Result::ok) {
        counter.row(
            names
                .iter()
                .map(String::as_str)
                .zip(row.iter().map(kind_of_text)),
        );
    }
    counter.done(size)
}

/// Two columns may have one name in a file; the second gets a number.
fn unique(names: Option<&csv::StringRecord>) -> Vec<String> {
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let names = names.into_iter().flat_map(|names| names.iter());
    names
        .map(|name| {
            let name = name.trim().to_string();
            let count = seen.entry(name.clone()).or_default();
            *count += 1;
            match *count {
                1 => name,
                n => format!("{name} ({n})"),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// By name.
    fn columns(measured: &Measured) -> Vec<(&str, Option<Kind>, u64)> {
        let columns = measured.columns.iter();
        let mut columns: Vec<_> = columns
            .map(|c| (c.name.as_str(), c.kind, c.empty))
            .collect();
        columns.sort_by_key(|column| column.0);
        columns
    }

    #[test]
    fn a_list_of_documents_is_counted_with_its_columns_and_what_is_empty() {
        let measured = document(
            &json!([
                {"numer": 1, "badanie": "TK", "data": "2026-12-24"},
                {"numer": 2, "badanie": null, "data": "2026-12-24T10:00:00Z", "opis": "x"},
                {"numer": 3, "badanie": "", "data": ""},
                {"numer": null, "badanie": " "},
            ]),
            100,
        );
        assert_eq!((measured.rows, measured.empty_rows), (Some(4), 1));
        assert_eq!(
            columns(&measured),
            [
                ("badanie", Some(Kind::Text), 3),
                ("data", Some(Kind::DateYmd), 2),
                ("numer", Some(Kind::Number), 1),
                ("opis", Some(Kind::Text), 3),
            ]
        );
    }

    #[test]
    fn rows_are_found_in_the_envelope_of_the_answer() {
        let one = document(&json!({"total": 2, "wyniki": [{"a": 1}, {"a": 2}]}), 0);
        assert_eq!(one.rows, Some(2));
        assert_eq!(columns(&one), [("a", Some(Kind::Number), 0)]);
        // Two lists: which one has the rows is not known, so the answer is one row.
        let two = document(&json!({"a": [1], "b": [2]}), 0);
        assert_eq!(two.rows, Some(1));
        assert_eq!(document(&json!([]), 0).rows, Some(0));
        assert_eq!(document(&Value::Null, 0).rows, Some(0));
    }

    #[test]
    fn a_table_in_a_text_has_the_columns_of_its_first_line() {
        let measured = text("numer;wynik;data\n1;5,1;24.12.2026\n2;<5;1.1.2026\n;;\n");
        assert_eq!((measured.rows, measured.empty_rows), (Some(3), 1));
        assert_eq!(
            columns(&measured),
            [
                ("data", Some(Kind::DateDots), 1),
                ("numer", Some(Kind::Number), 1),
                ("wynik", Some(Kind::Text), 1),
            ]
        );
        let empty = text("\u{feff}numer,imię i nazwisko\r\n");
        assert_eq!(empty.rows, Some(0));
        assert_eq!(empty.columns.len(), 2);
        let twice = text("a,a\n1,x\n");
        assert_eq!(
            columns(&twice),
            [("a", Some(Kind::Number), 0), ("a (2)", Some(Kind::Text), 0)]
        );
    }

    #[test]
    fn a_text_that_is_no_table_has_only_lines() {
        for (said, rows) in [
            ("Dzień dobry, w załączniku wyniki.\n\nPozdrawiam", 2),
            ("Pacjent czuje się dobrze, bez gorączki.", 1),
            ("", 0),
        ] {
            let measured = text(said);
            assert_eq!(measured.rows, Some(rows), "{said}");
            assert!(measured.columns.is_empty(), "{said}");
        }
    }

    #[test]
    fn a_document_in_every_line_is_a_row() {
        let measured = text("{\"a\": 1}\n{\"a\": \"x\"}\n\n{\"b\": true}\n");
        assert_eq!(measured.rows, Some(3));
        assert_eq!(
            columns(&measured),
            [("a", Some(Kind::Text), 1), ("b", Some(Kind::Flag), 2)]
        );
    }

    #[test]
    fn numbers_and_dates_are_told_from_words() {
        for (said, kind) in [
            ("00123", Kind::Number),
            ("-3,5", Kind::Number),
            ("1e-6", Kind::Number),
            ("NaN", Kind::Text),
            ("-", Kind::Text),
            ("1.2.3", Kind::Text),
            ("24/12/2026 10:15", Kind::DateSlashes),
            ("2026-12", Kind::Text),
            ("TRUE", Kind::Flag),
        ] {
            assert_eq!(kind_of_text(said), Some(kind), "{said}");
        }
    }
}
