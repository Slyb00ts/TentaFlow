// ===== File: hl7v2/letters.rs - the character set MSH-18 names =====

use encoding_rs::Encoding;

use super::problem::{Problem, Rule};

const PLACE: &str = "MSH-18";

/// The names of table 0211 this program reads, and what each one is. Systems that say
/// 8859/1 or 8859/9 send the Windows set that holds it, the web reads them so too.
const SETS: [(&str, &Encoding); 15] = [
    ("UNICODE UTF-8", encoding_rs::UTF_8),
    ("UNICODE", encoding_rs::UTF_8),
    ("8859/1", encoding_rs::WINDOWS_1252),
    ("8859/2", encoding_rs::ISO_8859_2),
    ("8859/3", encoding_rs::ISO_8859_3),
    ("8859/4", encoding_rs::ISO_8859_4),
    ("8859/5", encoding_rs::ISO_8859_5),
    ("8859/6", encoding_rs::ISO_8859_6),
    ("8859/7", encoding_rs::ISO_8859_7),
    ("8859/8", encoding_rs::ISO_8859_8),
    ("8859/9", encoding_rs::WINDOWS_1254),
    ("8859/15", encoding_rs::ISO_8859_15),
    ("GB 18030-2000", encoding_rs::GB18030),
    ("KS X 1001", encoding_rs::EUC_KR),
    ("BIG-5", encoding_rs::BIG5),
];

/// How the letters of a message are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Letters {
    /// Nothing is said, so the standard means plain ASCII.
    Ascii,
    In(&'static Encoding),
}

impl Letters {
    /// The set a name means: one of table 0211, or one many systems send although it is
    /// not there (`WINDOWS-1250`, `utf-8`).
    pub fn named(name: &str) -> Option<Self> {
        let name = name.trim();
        if name.is_empty() || name.eq_ignore_ascii_case("ASCII") {
            return Some(Self::Ascii);
        }
        let mut sets = SETS.iter();
        let known = sets.find(|(known, _)| known.eq_ignore_ascii_case(name));
        let encoding = known.map(|(_, encoding)| *encoding);
        let encoding = encoding.or_else(|| Encoding::for_label_no_replacement(name.as_bytes()))?;
        // Two bytes a letter would hide the separators from everything on the way.
        encoding.is_ascii_compatible().then_some(Self::In(encoding))
    }

    /// The text of a message. ASCII with other letters in it is read as `otherwise`, and
    /// as UTF-8 when it is that; what still does not fit is refused, never replaced.
    pub fn read(self, bytes: &[u8], otherwise: Option<Self>) -> Result<(String, Self), Problem> {
        let refused = || Problem::new(PLACE, Rule::Letters);
        match self {
            Self::Ascii if bytes.is_ascii() => {
                let text = std::str::from_utf8(bytes).map_err(|_| refused())?;
                Ok((text.to_string(), self))
            }
            Self::Ascii => match (std::str::from_utf8(bytes), otherwise) {
                (Ok(text), _) => Ok((text.to_string(), Self::In(encoding_rs::UTF_8))),
                (Err(_), Some(Self::In(encoding))) => Self::In(encoding).read(bytes, None),
                (Err(_), _) => Err(refused()),
            },
            Self::In(encoding) => {
                let text = encoding.decode_without_bom_handling_and_without_replacement(bytes);
                Ok((text.ok_or_else(refused)?.into_owned(), self))
            }
        }
    }

    /// The bytes of a message; a letter its set does not have is refused.
    pub fn write(self, text: &str) -> Result<Vec<u8>, Problem> {
        let refused = || Problem::new(PLACE, Rule::Letters);
        match self {
            Self::Ascii if text.is_ascii() => Ok(text.as_bytes().to_vec()),
            Self::Ascii => Err(refused()),
            Self::In(encoding) => {
                let (bytes, _, unknown) = encoding.encode(text);
                if unknown {
                    return Err(refused());
                }
                Ok(bytes.into_owned())
            }
        }
    }
}

/// What MSH-18 of raw bytes says. Everything this program reads keeps ASCII as it is,
/// so the header can be cut before its letters are known.
pub(super) fn named_in(message: &[u8]) -> Result<Letters, Problem> {
    let header = message
        .split(|byte| matches!(byte, b'\r' | b'\n'))
        .next()
        .unwrap_or_default();
    let Some(separator) = header.get(3) else {
        return Ok(Letters::Ascii);
    };
    let field = header
        .split(|byte| byte == separator)
        .nth(17)
        .unwrap_or_default();
    // The second repetition names a set a message changes to on the way.
    let first = field.split(|byte| *byte == b'~').next().unwrap_or_default();
    let name = std::str::from_utf8(first).ok().and_then(Letters::named);
    name.ok_or_else(|| Problem::new(PLACE, Rule::CharacterSet))
}
