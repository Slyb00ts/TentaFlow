// ===== File: fhir/fhirpath/words.rs - cuts an expression into words and signs =====

use super::Unread;

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Word {
    Name(String),
    /// A name between backticks, which is never a keyword.
    Quoted(String),
    Text(String),
    Number(String),
    /// After `@`: a date, a date with a time or a time.
    Moment(String),
    /// After `%`.
    Variable(String),
    /// After `$`.
    Own(String),
    Sign(&'static str),
}

const SIGNS: [&str; 24] = [
    "<=", ">=", "!=", "!~", "(", ")", "[", "]", "{", "}", ".", ",", "=", "~", "<", ">", "|", "+",
    "-", "*", "/", "&", "?", ":",
];

fn is_in_name(letter: char) -> bool {
    letter.is_ascii_alphanumeric() || letter == '_'
}

pub(super) fn words_of(text: &str) -> Result<Vec<Word>, Unread> {
    let mut words = Vec::new();
    let mut rest = text.trim_start();
    while let Some(first) = rest.chars().next() {
        let (word, after) = match first {
            '/' if rest.starts_with("//") => {
                rest = rest.split_once('\n').map_or("", |(_, after)| after);
                rest = rest.trim_start();
                continue;
            }
            '/' if rest.starts_with("/*") => {
                let (_, after) = rest.split_once("*/").ok_or(Unread::Expression)?;
                rest = after.trim_start();
                continue;
            }
            '\'' => quoted(rest, '\'').map(|(text, after)| (Word::Text(text), after))?,
            '`' | '"' => quoted(rest, first).map(|(text, after)| (Word::Quoted(text), after))?,
            '%' if rest[1..].starts_with(['\'', '`', '"']) => {
                let sign = rest[1..].chars().next().unwrap_or('\'');
                quoted(&rest[1..], sign).map(|(text, after)| (Word::Variable(text), after))?
            }
            '%' => name_after(rest, Word::Variable)?,
            '$' => name_after(rest, Word::Own)?,
            '@' => {
                let is_in =
                    |c: char| c.is_ascii_digit() || matches!(c, '-' | ':' | 'T' | '+' | 'Z' | '.');
                let end = rest[1..]
                    .find(|c| !is_in(c))
                    .map_or(rest.len(), |at| at + 1);
                (Word::Moment(rest[1..end].to_owned()), &rest[end..])
            }
            '0'..='9' => number(rest),
            _ if is_in_name(first) => {
                let end = rest.find(|c| !is_in_name(c)).unwrap_or(rest.len());
                (Word::Name(rest[..end].to_owned()), &rest[end..])
            }
            _ => {
                let sign = SIGNS.into_iter().find(|sign| rest.starts_with(sign));
                let sign = sign.ok_or(Unread::Expression)?;
                (Word::Sign(sign), &rest[sign.len()..])
            }
        };
        words.push(word);
        rest = after.trim_start();
    }
    Ok(words)
}

fn name_after(rest: &str, word: fn(String) -> Word) -> Result<(Word, &str), Unread> {
    let end = rest[1..]
        .find(|c| !is_in_name(c))
        .map_or(rest.len(), |at| at + 1);
    if end == 1 {
        return Err(Unread::Expression);
    }
    Ok((word(rest[1..end].to_owned()), &rest[end..]))
}

fn number(rest: &str) -> (Word, &str) {
    let digits = |text: &str| {
        text.find(|c: char| !c.is_ascii_digit())
            .unwrap_or(text.len())
    };
    let mut end = digits(rest);
    let after = &rest[end..];
    // `1.not()` is a function of the number 1, `1.5` a number.
    if after.starts_with('.') && after[1..].starts_with(|c: char| c.is_ascii_digit()) {
        end += 1 + digits(&after[1..]);
    }
    (Word::Number(rest[..end].to_owned()), &rest[end..])
}

fn quoted(rest: &str, sign: char) -> Result<(String, &str), Unread> {
    let mut read = String::new();
    let mut letters = rest.char_indices().skip(1);
    while let Some((at, letter)) = letters.next() {
        if letter == sign {
            return Ok((read, &rest[at + 1..]));
        }
        if letter != '\\' {
            read.push(letter);
            continue;
        }
        match letters.next().ok_or(Unread::Expression)?.1 {
            'n' => read.push('\n'),
            'r' => read.push('\r'),
            't' => read.push('\t'),
            'f' => read.push('\u{c}'),
            'u' => {
                let digits: String = letters.by_ref().take(4).map(|(_, digit)| digit).collect();
                let number = u32::from_str_radix(&digits, 16).map_err(|_| Unread::Expression)?;
                read.push(char::from_u32(number).ok_or(Unread::Expression)?);
            }
            itself => read.push(itself),
        }
    }
    Err(Unread::Expression)
}
