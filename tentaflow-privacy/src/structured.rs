// ============ File: structured.rs - Edit JSON string ranges without rewriting the surrounding wire representation. ============

pub mod xml;

use super::Replacement;
use anyhow::{bail, ensure, Context, Result};
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Cell {
    Key,
    Text,
    Scalar,
}

/// Object names use RFC 6901 escaping. Array indices are represented by a wildcard.
pub fn edit_json(
    raw: &str,
    mut edit: impl FnMut(&str, Cell, &str) -> Result<Vec<Replacement>>,
) -> Result<String> {
    ensure!(raw.len() <= 16 * 1024 * 1024, "record size limit");
    serde_json::from_str::<serde_json::Value>(raw).context("invalid JSON")?;
    let mut walker = Walker {
        raw,
        pos: 0,
        copied: 0,
        output: String::with_capacity(raw.len()),
        fields: 0,
    };
    walker.visit("", &mut edit)?;
    walker.space();
    ensure!(walker.pos == raw.len(), "trailing data");
    walker.output.push_str(&raw[walker.copied..]);
    Ok(walker.output)
}

struct Walker<'a> {
    raw: &'a str,
    pos: usize,
    copied: usize,
    output: String,
    fields: usize,
}

impl Walker<'_> {
    fn space(&mut self) {
        while self
            .raw
            .as_bytes()
            .get(self.pos)
            .is_some_and(u8::is_ascii_whitespace)
        {
            self.pos += 1
        }
    }

    fn take(&mut self, ch: u8) -> bool {
        self.space();
        if self.raw.as_bytes().get(self.pos) == Some(&ch) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn string(&mut self) -> Result<(usize, String)> {
        ensure!(self.take(b'"'), "expected string");
        let start = self.pos;
        while let Some(&v) = self.raw.as_bytes().get(self.pos) {
            self.pos += 1;
            if v == b'\\' {
                self.pos += 1
            } else if v == b'"' {
                return Ok((start, serde_json::from_str(&self.raw[start - 1..self.pos])?));
            }
        }
        bail!("unterminated string")
    }

    fn replace(&mut self, start: usize, text: &str, edits: Vec<Replacement>) -> Result<()> {
        let mut raw_at = start;
        let mut decoded = 0;
        for edit in edits {
            ensure!(
                decoded <= edit.start
                    && edit.start < edit.end
                    && text.get(edit.start..edit.end).is_some(),
                "invalid range"
            );
            for target in [edit.start, edit.end] {
                for ch in text[decoded..target].chars() {
                    let prefix = self.raw.get(raw_at..).context("invalid position")?;
                    raw_at += if prefix.starts_with("\\u") {
                        6 * ch.len_utf16()
                    } else if prefix.starts_with('\\') {
                        2
                    } else {
                        ch.len_utf8()
                    };
                }
                ensure!(
                    raw_at < self.pos && raw_at >= self.copied,
                    "invalid range in record"
                );
                if target == edit.start {
                    self.output.push_str(&self.raw[self.copied..raw_at]);
                    let encoded = serde_json::to_string(&edit.marker)?;
                    self.output.push_str(&encoded[1..encoded.len() - 1]);
                } else {
                    self.copied = raw_at;
                }
                decoded = target;
            }
        }
        Ok(())
    }

    fn visit(
        &mut self,
        path: &str,
        edit: &mut impl FnMut(&str, Cell, &str) -> Result<Vec<Replacement>>,
    ) -> Result<()> {
        self.fields += 1;
        ensure!(
            self.fields <= 65_536 && path.len() <= 4096,
            "record complexity limit"
        );
        if self.take(b'{') {
            if self.take(b'}') {
                return Ok(());
            }
            let mut keys = BTreeSet::new();
            loop {
                let (_, key) = self.string()?;
                ensure!(
                    key != "*" && key.len() <= 256 && !key.chars().any(char::is_control),
                    "unsafe key"
                );
                ensure!(keys.insert(key.clone()), "duplicate field");
                let field = format!("{path}/{}", key.replace('~', "~0").replace('/', "~1"));
                ensure!(
                    edit(&field, Cell::Key, &key)?.is_empty(),
                    "key requires review"
                );
                ensure!(self.take(b':'), "expected value");
                self.visit(&field, edit)?;
                if self.take(b'}') {
                    break;
                }
                ensure!(self.take(b','), "expected field");
            }
        } else if self.take(b'[') {
            if self.take(b']') {
                return Ok(());
            }
            let field = format!("{path}/*");
            loop {
                self.visit(&field, edit)?;
                if self.take(b']') {
                    break;
                }
                ensure!(self.take(b','), "expected element");
            }
        } else if self.raw.as_bytes().get(self.pos) == Some(&b'"') {
            let (start, text) = self.string()?;
            self.replace(start, &text, edit(path, Cell::Text, &text)?)?;
        } else {
            let start = self.pos;
            while let Some(c) = self.raw.as_bytes().get(self.pos) {
                if c.is_ascii_whitespace() || b",]}".contains(c) {
                    break;
                }
                self.pos += 1;
            }
            ensure!(
                self.pos > start
                    && edit(path, Cell::Scalar, &self.raw[start..self.pos])?.is_empty(),
                "typed field requires review"
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn escaped_names_and_surrogate_pairs_preserve_every_other_wire_byte() {
        let src = r#"{ "a/b" : [{"v":"\ud83d\udc64 Jan \u017buk\nD\u0142ug"}, {"v":"May"}], "n":-1.10e+00 }"#;
        let out = edit_json(src, |path, kind, value| {
            if kind == Cell::Text && value.contains("Jan") {
                assert_eq!(path, "/a~1b/*/v");
                let start = value.find("Jan").unwrap();
                return Ok(vec![Replacement {
                    start,
                    end: start + "Jan Żuk".len(),
                    marker: "[ukryto]".into(),
                }]);
            }
            Ok(vec![])
        })
        .unwrap();
        assert_eq!(out, src.replace(r"Jan \u017buk", "[ukryto]"));
        assert!(edit_json(r#"{"x":"1","\u0078":"2"}"#, |_, _, _| Ok(vec![])).is_err());
    }
}

/// A CSV release must keep the original Unicode, quoting and record delimiters.
/// Restrict the dialect to comma-separated UTF-8 with a single header record.
pub fn edit_csv(
    raw: &str,
    mut edit: impl FnMut(&str, Cell, &str) -> Result<Vec<Replacement>>,
) -> Result<String> {
    ensure!(
        raw.len() <= 16 * 1024 * 1024 && !raw.contains('\0'),
        "invalid CSV size or encoding"
    );
    let bytes = raw.as_bytes();
    let mut at = if raw.starts_with('\u{feff}') { 3 } else { 0 };
    let mut copied = 0;
    let mut output = String::with_capacity(raw.len());
    let mut headers = Vec::<String>::new();
    let mut names = BTreeSet::new();
    let mut row = 0;
    let mut column = 0;
    let mut fields = 0;
    while at <= bytes.len() {
        fields += 1;
        ensure!(fields <= 1_000_000 && column < 512, "CSV field limit");
        let quoted = bytes.get(at) == Some(&b'"');
        at += usize::from(quoted);
        let start = at;
        while let Some(&v) = bytes.get(at) {
            if quoted && v == b'"' {
                if bytes.get(at + 1) != Some(&b'"') {
                    break;
                }
                at += 2;
            } else if !quoted && matches!(v, b',' | b'\r' | b'\n') {
                break;
            } else {
                ensure!(v != b'"', "unescaped quote");
                at += 1;
            }
        }
        let end = at;
        if quoted {
            ensure!(bytes.get(at) == Some(&b'"'), "unbalanced quotes");
            at += 1;
        }
        let value = raw[start..end].replace("\"\"", "\"");
        if row == 0 {
            ensure!(
                !value.is_empty() && value.len() <= 256 && names.insert(value.to_lowercase()),
                "invalid header"
            );
            let path = format!("/{}", value.replace('~', "~0").replace('/', "~1"));
            ensure!(
                edit(&path, Cell::Key, &value)?.is_empty(),
                "CSV keys cannot be edited"
            );
            headers.push(path);
        } else {
            let path = headers.get(column).context("unmapped column")?;
            let mut cursor = start;
            let mut prev = 0;
            for change in edit(path, Cell::Text, &value)? {
                ensure!(
                    prev <= change.start
                        && change.start < change.end
                        && value.get(change.start..change.end).is_some(),
                    "invalid edit"
                );
                ensure!(
                    !change.marker.contains([',', '"', '\r', '\n']),
                    "unsafe CSV replacement"
                );
                for target in [change.start, change.end] {
                    let part = &value[prev..target];
                    cursor += part.len() + part.bytes().filter(|b| *b == b'"').count();
                    ensure!(cursor <= end && copied <= cursor, "invalid CSV range");
                    if target == change.start {
                        output.push_str(&raw[copied..cursor]);
                        output.push_str(&change.marker);
                    } else {
                        copied = cursor
                    }
                    prev = target;
                }
            }
        }
        column += 1;
        match bytes.get(at) {
            Some(b',') => {
                at += 1;
                continue;
            }
            Some(b'\n') => at += 1,
            Some(b'\r') => {
                at += 1;
                at += usize::from(bytes.get(at) == Some(&b'\n'));
            }
            None => (),
            _ => bail!("invalid CSV delimiter"),
        }
        ensure!(column == headers.len(), "missing column");
        row += 1;
        column = 0;
        if at == bytes.len() {
            break;
        }
    }
    ensure!(row >= 2, "empty CSV");
    output.push_str(&raw[copied..]);
    Ok(output)
}

#[cfg(test)]
mod csv_integrity {
    use super::*;
    #[test]
    fn escaped_csv_is_preserved_and_added_or_repeated_columns_are_rejected() {
        let csv = "\u{feff}col,who,n\r\n\"test\n\"\"a\"\"\",\"Łukasz \"\"Li\"\"!\",3\r\n";
        let result = edit_csv(csv, |path, kind, v| {
            if path == "/who" && kind == Cell::Text {
                Ok(vec![Replacement {
                    start: 0,
                    end: v.len() - 1,
                    marker: "[ukryto]".into(),
                }])
            } else {
                Ok(vec![])
            }
        })
        .unwrap();
        assert_eq!(result, csv.replace("Łukasz \"\"Li\"\"", "[ukryto]"));
        for bad in ["name,Name\na,b", "foo\nbar,baz", "a,b\nok", "a\n\"x\"y"] {
            assert!(edit_csv(bad, |_, _, _| Ok(vec![])).is_err());
        }
    }
}
