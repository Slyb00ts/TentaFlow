// ===== File: hl7v2/text.rs - plain text inside a value =====
//
// A separator inside a text is written as an escape sequence: `\T\` is `&`.
// Sequences that only change how a text looks (`\H\`, `\.ce\`) or that belong to one
// system (`\Z..\`) are left as they stand: this program does not know what is lost
// without them.

use super::letters::Letters;
use super::problem::{Problem, Rule};
use super::Separators;

/// Where a text begins a new line.
const NEW_LINE: &str = ".br";

pub(super) fn unescape(text: &str, separators: &Separators, letters: Letters) -> String {
    let Some(escape) = separators.escape.filter(|escape| text.contains(*escape)) else {
        return text.to_string();
    };
    let mut plain = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once(escape) {
        plain.push_str(before);
        let sequence = after.split_once(escape);
        let meant = sequence.and_then(|(code, after)| {
            let meaning = meaning(code, separators, letters)?;
            Some((meaning, after))
        });
        match meant {
            Some((meaning, after)) => {
                plain.push_str(&meaning);
                rest = after;
            }
            None => {
                // Not a sequence known here, up to its own end.
                let code = sequence.map_or("", |(code, _)| code);
                plain.push(escape);
                plain.push_str(code);
                rest = &after[code.len()..];
                if let Some(after) = rest.strip_prefix(escape).filter(|_| !code.is_empty()) {
                    plain.push(escape);
                    rest = after;
                }
            }
        }
    }
    plain.push_str(rest);
    plain
}

fn meaning(code: &str, separators: &Separators, letters: Letters) -> Option<String> {
    let sign = match code {
        "F" => Some(separators.field),
        "S" => Some(separators.component),
        "T" => separators.subcomponent,
        "R" => Some(separators.repetition),
        "E" => separators.escape,
        "P" => separators.truncation,
        NEW_LINE => Some('\n'),
        _ => None,
    };
    if sign.is_some() {
        return sign.map(String::from);
    }
    let digits = code.strip_prefix('X').filter(|digits| !digits.is_empty())?;
    let pairs: Option<Vec<&str>> = (0..digits.len())
        .step_by(2)
        .map(|at| digits.get(at..at + 2))
        .collect();
    let bytes: Option<Vec<u8>> = pairs?
        .into_iter()
        .map(|pair| u8::from_str_radix(pair, 16).ok())
        .collect();
    let (text, _) = letters.read(&bytes?, None).ok()?;
    Some(text)
}

pub(super) fn escape(text: &str, separators: &Separators) -> Result<String, Problem> {
    let mut written = String::with_capacity(text.len());
    let text = text.replace("\r\n", "\n");
    for letter in text.chars() {
        let code = match letter {
            sign if sign == separators.field => "F",
            sign if sign == separators.component => "S",
            sign if sign == separators.repetition => "R",
            sign if Some(sign) == separators.escape => "E",
            sign if Some(sign) == separators.subcomponent => "T",
            sign if Some(sign) == separators.truncation => "P",
            '\n' | '\r' => NEW_LINE,
            sign if sign.is_ascii_control() => &format!("X{:02X}", u32::from(sign)),
            _ => {
                written.push(letter);
                continue;
            }
        };
        let missing = || Problem::new("MSH-2", Rule::NothingToEscapeWith);
        let escape = separators.escape.ok_or_else(missing)?;
        written.push(escape);
        written.push_str(code);
        written.push(escape);
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> String {
        unescape(text, &Separators::USUAL, Letters::named("8859/2").unwrap())
    }

    #[test]
    fn a_text_with_separators_comes_back_as_it_was() {
        let text = "a|b^c~d\\e&f#g\nżółć\u{1}\t";
        let written = escape(text, &Separators::USUAL).unwrap();
        assert_eq!(written, r"a\F\b\S\c\R\d\E\e\T\f#g\.br\żółć\X01\\X09\");
        assert_eq!(read(&written), text);

        let newer = Separators {
            truncation: Some('#'),
            ..Separators::USUAL
        };
        assert_eq!(escape("a#", &newer).unwrap(), r"a\P\");
        let poorer = Separators {
            escape: None,
            subcomponent: None,
            ..Separators::USUAL
        };
        assert_eq!(escape("a&b", &poorer).unwrap(), "a&b");
        assert_eq!(
            escape("a|b", &poorer),
            Err(Problem::new("MSH-2", Rule::NothingToEscapeWith))
        );
    }

    #[test]
    fn what_a_sequence_means_is_read_and_the_rest_is_left() {
        // 0xBF is `ż` in the character set of this message.
        assert_eq!(read(r"\XBF0D0A\"), "ż\r\n");
        for text in [
            r"\H\pilne\N\",
            r"\.ce\tytuł",
            r"\Z12\",
            r"\X1\",
            r"\XZZ\",
            r"koszt 5\2 szt.",
            r"\",
            r"\\",
            r"a\\b\",
        ] {
            assert_eq!(read(text), text);
        }
        assert_eq!(read(r"\H\a\T\b\N\"), r"\H\a&b\N\");
        assert_eq!(read(r"C:\dane\F\x"), r"C:\dane\F\x");
    }
}
