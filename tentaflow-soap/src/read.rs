//! Reads XML that came from another system.
//!
//! A cheap first pass refuses what would be expensive or dangerous to build a
//! tree from: a DTD (and with it every entity but the five predefined ones), a
//! document too large, too deep, or with too many names on one tag. The tree is
//! built only from what passed.

use encoding_rs::{Encoding, UTF_8};
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use roxmltree::{Document, ParsingOptions};

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub bytes: usize,
    pub nodes: u32,
    pub depth: usize,
    /// Attributes of one tag.
    pub attributes: usize,
}

/// One file of a description.
pub const DESCRIPTION: Limits = Limits {
    bytes: 4 << 20,
    nodes: 400_000,
    depth: 64,
    attributes: 128,
};

/// A message of a service.
pub const MESSAGE: Limits = Limits {
    bytes: 16 << 20,
    nodes: 1_000_000,
    depth: 100,
    attributes: 128,
};

/// Namespaces known at one place of a document.
const MAX_NAMESPACES: usize = 128;
/// Longest name of a namespace. Every name in a document is compared together
/// with its namespace, so a long one costs far more than its own length.
pub(crate) const MAX_NAMESPACE_BYTES: usize = 2_000;
/// The parser copies every known namespace to a tag that declares one of its
/// own; this bounds the copying in a whole document.
const MAX_NAMESPACE_WORK: usize = 200_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ReadError {
    #[error("this is not a well-formed XML document")]
    Malformed,
    #[error("the document has a DTD, which is never accepted")]
    Dtd,
    #[error("the document is too large, too deep or too complex")]
    TooLarge,
    #[error("the text encoding of the document is unknown or broken")]
    Encoding,
}

/// The document as text. A byte order mark says how it is written, then the
/// `charset` it was sent with, then its own first line.
pub fn decode(bytes: &[u8], charset: Option<&str>, limits: &Limits) -> Result<String, ReadError> {
    if bytes.len() > limits.bytes {
        return Err(ReadError::TooLarge);
    }
    let named = |label: &str| Encoding::for_label(label.as_bytes()).ok_or(ReadError::Encoding);
    let encoding = match (Encoding::for_bom(bytes), charset, declared(bytes)) {
        (Some((marked, _)), _, _) => marked,
        (None, Some(charset), _) => named(charset)?,
        // A first line that can be read byte by byte is not UTF-16, whatever it
        // says; programs that write text to a file often leave it so.
        (None, None, Some(label)) if label.to_ascii_lowercase().starts_with("utf-16") => UTF_8,
        (None, None, Some(label)) => named(&label)?,
        (None, None, None) => UTF_8,
    };
    let (text, _, broken) = encoding.decode(bytes);
    if broken {
        return Err(ReadError::Encoding);
    }
    Ok(text.into_owned())
}

/// The encoding named in `<?xml ... encoding="..."?>`.
fn declared(bytes: &[u8]) -> Option<String> {
    let line = bytes.strip_prefix(b"<?xml")?;
    let line = &line[..line.windows(2).take(200).position(|pair| pair == b"?>")?];
    let line = std::str::from_utf8(line).ok()?;
    let value = line.split_once("encoding")?.1.trim_start();
    let value = value.strip_prefix('=')?.trim_start();
    let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    Some(value[1..].split(quote).next()?.to_string())
}

/// The tree of a document that keeps within the limits.
pub fn parse<'a>(text: &'a str, limits: &Limits) -> Result<Document<'a>, ReadError> {
    screen(text, limits)?;
    let options = ParsingOptions {
        allow_dtd: false,
        nodes_limit: limits.nodes,
        ..ParsingOptions::default()
    };
    Document::parse_with_options(text, options).map_err(|error| match error {
        roxmltree::Error::DtdDetected => ReadError::Dtd,
        roxmltree::Error::NodesLimitReached
        | roxmltree::Error::AttributesLimitReached
        | roxmltree::Error::NamespacesLimitReached => ReadError::TooLarge,
        _ => ReadError::Malformed,
    })
}

fn screen(text: &str, limits: &Limits) -> Result<(), ReadError> {
    if text.len() > limits.bytes.saturating_mul(3) {
        return Err(ReadError::TooLarge);
    }
    let mut reader = Reader::from_str(text);
    let mut nodes = 0;
    let mut work = 0;
    // Namespaces known inside each open element.
    let mut open: Vec<usize> = Vec::new();
    loop {
        nodes += 1;
        if nodes > limits.nodes {
            return Err(ReadError::TooLarge);
        }
        match reader.read_event().map_err(|_| ReadError::Malformed)? {
            Event::DocType(_) => return Err(ReadError::Dtd),
            Event::Start(tag) => {
                let known = namespaces(&tag, &open, limits, &mut work)?;
                open.push(known);
            }
            Event::Empty(tag) => {
                namespaces(&tag, &open, limits, &mut work)?;
            }
            Event::End(_) => {
                open.pop();
            }
            Event::Eof => return Ok(()),
            _ => {}
        }
    }
}

/// How many namespaces are known inside `tag`.
fn namespaces(
    tag: &BytesStart,
    open: &[usize],
    limits: &Limits,
    work: &mut usize,
) -> Result<usize, ReadError> {
    if open.len() >= limits.depth {
        return Err(ReadError::TooLarge);
    }
    let mut attributes = 0;
    let mut declared = 0;
    // The check for repeated names costs the square of their number, and the
    // parser makes it anyway once the number is known to be small.
    for attribute in tag.attributes().with_checks(false) {
        let attribute = attribute.map_err(|_| ReadError::Malformed)?;
        attributes += 1;
        if attributes > limits.attributes {
            return Err(ReadError::TooLarge);
        }
        let name = attribute.key.as_ref();
        if name == b"xmlns" || name.starts_with(b"xmlns:") {
            declared += 1;
            if attribute.value.len() > MAX_NAMESPACE_BYTES {
                return Err(ReadError::TooLarge);
            }
        }
    }
    let known = open.last().copied().unwrap_or(0) + declared;
    if declared > 0 {
        *work += known * known;
    }
    if known > MAX_NAMESPACES || *work > MAX_NAMESPACE_WORK {
        return Err(ReadError::TooLarge);
    }
    Ok(known)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(text: &str) -> ReadError {
        parse(text, &MESSAGE).expect_err("the document is refused")
    }

    #[test]
    fn a_document_with_a_dtd_or_an_entity_is_refused() {
        let entity = r#"<!DOCTYPE a [<!ENTITY x SYSTEM "file:///etc/passwd">]><a>&x;</a>"#;
        assert_eq!(refused(entity), ReadError::Dtd);
        assert_eq!(refused("<!DOCTYPE a><a/>"), ReadError::Dtd);
        assert_eq!(refused("<a>&unknown;</a>"), ReadError::Malformed);
        let known = parse("<a>&lt;&#65;&amp;</a>", &MESSAGE).unwrap();
        assert_eq!(known.root_element().text(), Some("<A&"));
    }

    #[test]
    fn what_would_be_expensive_to_read_is_refused_before_a_tree_is_built() {
        let deep = "<a>".repeat(MESSAGE.depth + 1) + &"</a>".repeat(MESSAGE.depth + 1);
        assert_eq!(refused(&deep), ReadError::TooLarge);
        let wide: String = (0..=MESSAGE.attributes)
            .map(|n| format!(" a{n}=''"))
            .collect();
        assert_eq!(refused(&format!("<a{wide}/>")), ReadError::TooLarge);
        let declare = |from: usize| -> String {
            (from..from + 100)
                .map(|n| format!(" xmlns:n{n}='urn:{n}'"))
                .collect()
        };
        let many = format!("<a{}><b{}/></a>", declare(0), declare(100));
        assert_eq!(refused(&many), ReadError::TooLarge);
        let long = format!("<a xmlns='urn:{}'/>", "x".repeat(MAX_NAMESPACE_BYTES));
        assert_eq!(refused(&long), ReadError::TooLarge);
        let copied = format!(
            "<a{}>{}</a>",
            declare(0),
            "<b xmlns:m='urn:m'/>".repeat(30_000)
        );
        assert_eq!(refused(&copied), ReadError::TooLarge);
        let limits = Limits {
            nodes: 100,
            ..MESSAGE
        };
        let long = format!("<a>{}</a>", "<b/>".repeat(100));
        assert_eq!(parse(&long, &limits).unwrap_err(), ReadError::TooLarge);
        assert_eq!(
            decode(
                &[b' '; 20],
                None,
                &Limits {
                    bytes: 10,
                    ..MESSAGE
                }
            ),
            Err(ReadError::TooLarge)
        );
    }

    #[test]
    fn a_large_ordinary_answer_is_read() {
        let row =
            "<b:Wizyta xmlns:b='urn:dane' xmlns:i='urn:i' i:nil='true'><b:Id>1</b:Id></b:Wizyta>";
        let answer = format!("<a>{}</a>", row.repeat(50_000));
        assert!(parse(&answer, &MESSAGE).is_ok());
    }

    #[test]
    fn a_document_is_read_in_the_encoding_it_is_written_in() {
        let read = |bytes: &[u8], charset| decode(bytes, charset, &MESSAGE);
        let polish = b"<?xml version='1.0' encoding='windows-1250'?><a>\x9c</a>";
        assert!(read(polish, None).unwrap().contains('ś'));
        assert!(read(b"<a>\xb6</a>", Some("iso-8859-2"))
            .unwrap()
            .contains('ś'));
        let mut wide = vec![0xff, 0xfe];
        wide.extend("<a>ś</a>".encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(read(&wide, None).unwrap(), "<a>ś</a>");
        assert_eq!(read(&wide, Some("utf-8")).unwrap(), "<a>ś</a>");
        let mislabelled = "<?xml version='1.0' encoding='utf-16'?><a>ś</a>";
        assert_eq!(read(mislabelled.as_bytes(), None).unwrap(), mislabelled);
        assert_eq!(read(b"<a>\xff</a>", None), Err(ReadError::Encoding));
        assert_eq!(read(b"<a/>", Some("no-such")), Err(ReadError::Encoding));
    }
}
