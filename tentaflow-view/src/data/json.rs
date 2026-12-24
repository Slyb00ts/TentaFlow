// =============================================================================
// File: tentaflow-view/src/data/json.rs
// Purpose: Data written as JSON, kept in the order it came and with its numbers as
//          they were written.
// =============================================================================

use crate::node::Str;

/// Deeper than this nobody means it.
const DEEP: usize = 96;

#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Nothing,
    Is(bool),
    /// As it stands in the text; `1e400` and a number of 30 digits stay what they are.
    Number(Str),
    Text(Str),
    List(Vec<Json>),
    Named(Vec<(Str, Json)>),
}

impl Json {
    pub fn read(says: &str) -> Option<Json> {
        let mut reader = Reader { says, at: 0 };
        let own = reader.value(0)?;
        reader.space();
        (reader.at == says.len()).then_some(own)
    }

    pub fn get(&self, name: &str) -> Option<&Json> {
        match self {
            Json::Named(all) => all.iter().find(|own| &*own.0 == name).map(|own| &own.1),
            _ => None,
        }
    }

    pub fn list(&self) -> &[Json] {
        match self {
            Json::List(all) => all,
            _ => &[],
        }
    }

    pub fn named(&self) -> &[(Str, Json)] {
        match self {
            Json::Named(all) => all,
            _ => &[],
        }
    }

    pub fn number(&self) -> Option<f64> {
        match self {
            Json::Number(own) => own.parse().ok().filter(|own: &f64| own.is_finite()),
            _ => None,
        }
    }

    pub fn count(&self) -> Option<usize> {
        self.number().filter(|own| *own >= 0.0 && own.fract() == 0.0 && *own < 1e15).map(|own| own as usize)
    }

    pub fn text(&self) -> Option<&Str> {
        match self {
            Json::Text(own) => Some(own),
            _ => None,
        }
    }

    /// As one writes it by hand, two spaces for every step inside.
    pub fn write(&self) -> String {
        let mut all = String::new();
        self.put(&mut all, 0);
        all
    }

    fn put(&self, all: &mut String, deep: usize) {
        let line = |all: &mut String, deep: usize| {
            all.push('\n');
            all.extend(std::iter::repeat_n("  ", deep));
        };
        match self {
            Json::Nothing => all.push_str("null"),
            Json::Is(own) => all.push_str(if *own { "true" } else { "false" }),
            Json::Number(own) => all.push_str(own),
            Json::Text(own) => all.push_str(&quoted(own)),
            Json::List(own) if own.is_empty() => all.push_str("[]"),
            Json::Named(own) if own.is_empty() => all.push_str("{}"),
            Json::List(own) => {
                all.push('[');
                for (nth, one) in own.iter().enumerate() {
                    all.push_str(if nth > 0 { "," } else { "" });
                    line(all, deep + 1);
                    one.put(all, deep + 1);
                }
                line(all, deep);
                all.push(']');
            }
            Json::Named(own) => {
                all.push('{');
                for (nth, (name, one)) in own.iter().enumerate() {
                    all.push_str(if nth > 0 { "," } else { "" });
                    line(all, deep + 1);
                    all.push_str(&quoted(name));
                    all.push_str(": ");
                    one.put(all, deep + 1);
                }
                line(all, deep);
                all.push('}');
            }
        }
    }
}

/// With the marks around it, so that a space at the end is seen.
pub fn quoted(says: &str) -> String {
    let mut all = String::with_capacity(says.len() + 2);
    all.push('"');
    for letter in says.chars() {
        match letter {
            '"' => all.push_str("\\\""),
            '\\' => all.push_str("\\\\"),
            '\n' => all.push_str("\\n"),
            '\r' => all.push_str("\\r"),
            '\t' => all.push_str("\\t"),
            own if own.is_control() => all.push_str(&format!("\\u{:04x}", own as u32)),
            own => all.push(own),
        }
    }
    all.push('"');
    all
}

struct Reader<'a> {
    says: &'a str,
    at: usize,
}

impl Reader<'_> {
    fn left(&self) -> &str {
        &self.says[self.at..]
    }

    fn space(&mut self) {
        self.at = self.says.len() - self.left().trim_start_matches([' ', '\t', '\n', '\r']).len();
    }

    fn takes(&mut self, says: &str) -> bool {
        let is = self.left().starts_with(says);
        self.at += if is { says.len() } else { 0 };
        is
    }

    fn value(&mut self, deep: usize) -> Option<Json> {
        self.space();
        match self.left().bytes().next().filter(|_| deep < DEEP)? {
            b'{' => {
                self.at += 1;
                let mut all = Vec::new();
                self.space();
                if self.takes("}") {
                    return Some(Json::Named(all));
                }
                loop {
                    self.space();
                    let name = self.text()?;
                    self.space();
                    if !self.takes(":") {
                        return None;
                    }
                    all.push((name, self.value(deep + 1)?));
                    self.space();
                    if self.takes("}") {
                        return Some(Json::Named(all));
                    }
                    if !self.takes(",") {
                        return None;
                    }
                }
            }
            b'[' => {
                self.at += 1;
                let mut all = Vec::new();
                self.space();
                if self.takes("]") {
                    return Some(Json::List(all));
                }
                loop {
                    all.push(self.value(deep + 1)?);
                    self.space();
                    if self.takes("]") {
                        return Some(Json::List(all));
                    }
                    if !self.takes(",") {
                        return None;
                    }
                }
            }
            b'"' => self.text().map(Json::Text),
            b't' => self.takes("true").then_some(Json::Is(true)),
            b'f' => self.takes("false").then_some(Json::Is(false)),
            b'n' => self.takes("null").then_some(Json::Nothing),
            // Not JSON, but Python writes them.
            b'N' => self.takes("NaN").then(|| Json::Number("NaN".into())),
            b'I' => self.takes("Infinity").then(|| Json::Number("Infinity".into())),
            _ => self.number(),
        }
    }

    fn number(&mut self) -> Option<Json> {
        if self.takes("-Infinity") {
            return Some(Json::Number("-Infinity".into()));
        }
        let left = self.left();
        let own = &left[..left.find(|own: char| !own.is_ascii_digit() && !matches!(own, '-' | '+' | '.' | 'e' | 'E')).unwrap_or(left.len())];
        let is = own.parse::<f64>().is_ok() && !own.starts_with(['+', '.']);
        let own: Str = is.then(|| own.into())?;
        self.at += own.len();
        Some(Json::Number(own))
    }

    fn text(&mut self) -> Option<Str> {
        if !self.takes("\"") {
            return None;
        }
        let mut all = String::new();
        loop {
            let end = self.left().find(['"', '\\'])?;
            all.push_str(&self.left()[..end]);
            self.at += end + 1;
            if self.says.as_bytes()[self.at - 1] == b'"' {
                return Some(all.into());
            }
            let letter = self.left().chars().next()?;
            self.at += letter.len_utf8();
            all.push(match letter {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                'b' => '\u{8}',
                'f' => '\u{c}',
                '"' | '\\' | '/' => letter,
                'u' => {
                    let high = self.code()?;
                    if (0xd800..0xdc00).contains(&high) && self.takes("\\u") {
                        let low = self.code()?;
                        char::from_u32(0x10000 + ((high - 0xd800) << 10) + low.checked_sub(0xdc00).filter(|own| *own < 0x400)?)?
                    } else {
                        char::from_u32(high).unwrap_or('\u{fffd}')
                    }
                }
                _ => return None,
            });
        }
    }

    fn code(&mut self) -> Option<u32> {
        let own = self.left().get(..4).filter(|own| own.bytes().all(|own| own.is_ascii_hexdigit()))?;
        let code = u32::from_str_radix(own, 16).ok()?;
        self.at += 4;
        Some(code)
    }
}
