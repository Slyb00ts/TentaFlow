// ===== File: xml.rs - XML of documents sent by somebody else =====
//
// No document type, no entities but the five of XML itself, nothing fetched from
// anywhere, and limits on size, depth and the number of elements.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;

use quick_xml::events::{BytesStart, Event};
use quick_xml::name::ResolveResult;
use quick_xml::{NsReader, XmlVersion};

use crate::{DEEPEST, LARGEST, MOST_ELEMENTS};

pub const XHTML: &str = "http://www.w3.org/1999/xhtml";
const XML_OWN: &str = "http://www.w3.org/XML/1998/namespace";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotXml {
    TooLarge,
    Syntax,
    DocumentType,
    CharacterSet,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Element {
    /// Empty when the element is in none.
    pub namespace: Arc<str>,
    pub name: Box<str>,
    pub attributes: Vec<Attribute>,
    pub inside: Vec<Inside>,
    /// Where it stands in the text of the document.
    pub at: Range<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Attribute {
    pub namespace: Arc<str>,
    pub name: Box<str>,
    pub value: Box<str>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Inside {
    Element(Element),
    Text(String),
}

pub struct Document {
    pub root: Element,
    /// Comments and instructions to programs; they are not a part of the content.
    pub left_out: usize,
}

impl Element {
    pub fn elements(&self) -> impl Iterator<Item = &Element> {
        self.inside.iter().filter_map(|inside| match inside {
            Inside::Element(element) => Some(element),
            Inside::Text(_) => None,
        })
    }

    /// The text directly inside, without that of the elements.
    pub fn text(&self) -> Cow<'_, str> {
        let mut texts = self.inside.iter().filter_map(|inside| match inside {
            Inside::Text(text) => Some(text.as_str()),
            Inside::Element(_) => None,
        });
        let first = texts.next().unwrap_or_default();
        texts.fold(Cow::Borrowed(first), |all, more| all + more)
    }

    pub fn has_text(&self) -> bool {
        !self.text().trim_matches(is_space).is_empty()
    }
}

pub fn is_space(letter: char) -> bool {
    matches!(letter, ' ' | '\t' | '\r' | '\n')
}

/// A letter XML 1.0 lets into a document.
pub fn is_allowed(letter: char) -> bool {
    is_space(letter) || letter >= ' ' && !matches!(letter, '\u{fffe}' | '\u{ffff}')
}

/// The text of a file, by the mark at its beginning or by what its first line says.
pub fn decode(file: &[u8]) -> Result<Cow<'_, str>, NotXml> {
    if file.len() > LARGEST {
        return Err(NotXml::TooLarge);
    }
    let encoding = match encoding_rs::Encoding::for_bom(file) {
        Some((encoding, _)) => encoding,
        None => {
            let head = String::from_utf8_lossy(&file[..file.len().min(200)]);
            let head = head.split_once("?>").map_or("", |(head, _)| head);
            let named = head.split_once("encoding").and_then(|(_, rest)| {
                let rest = rest.trim_start_matches(|c| is_space(c) || c == '=');
                let sign = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
                rest[1..].split(sign).next()
            });
            match named {
                Some(name) => {
                    let known = encoding_rs::Encoding::for_label(name.as_bytes());
                    known.ok_or(NotXml::CharacterSet)?
                }
                None => encoding_rs::UTF_8,
            }
        }
    };
    let (text, _, has_wrong_letters) = encoding.decode(file);
    if has_wrong_letters {
        return Err(NotXml::CharacterSet);
    }
    Ok(text)
}

pub fn read(text: &str) -> Result<Document, NotXml> {
    if text.len() > LARGEST {
        return Err(NotXml::TooLarge);
    }
    let mut reader = NsReader::from_str(text.trim_start_matches('\u{feff}'));
    reader.config_mut().expand_empty_elements = true;
    reader.config_mut().check_comments = true;
    let mut names = Names::default();
    let mut open: Vec<Element> = Vec::new();
    let mut root = None;
    let mut left_out = 0;
    let mut elements = 0;
    loop {
        let start = reader.buffer_position() as usize;
        let event = reader.read_event().map_err(|_| NotXml::Syntax)?;
        let more = match event {
            Event::Start(tag) => {
                elements += 1;
                if elements > MOST_ELEMENTS || open.len() >= DEEPEST {
                    return Err(NotXml::TooLarge);
                }
                if root.is_some() {
                    return Err(NotXml::Syntax);
                }
                let mut opened = element(&reader, &tag, &mut names)?;
                opened.at = start..start;
                open.push(opened);
                continue;
            }
            Event::End(_) => {
                let mut closed = open.pop().ok_or(NotXml::Syntax)?;
                closed.at.end = reader.buffer_position() as usize;
                match open.last_mut() {
                    Some(above) => above.inside.push(Inside::Element(closed)),
                    None => root = Some(closed),
                }
                continue;
            }
            Event::Text(text) => text
                .xml10_content()
                .map_err(|_| NotXml::Syntax)?
                .into_owned(),
            Event::CData(text) => text
                .xml10_content()
                .map_err(|_| NotXml::Syntax)?
                .into_owned(),
            Event::GeneralRef(name) => {
                let letter = match name.resolve_char_ref().map_err(|_| NotXml::Syntax)? {
                    Some(letter) => letter,
                    None => match &*name.decode().map_err(|_| NotXml::Syntax)? {
                        "lt" => '<',
                        "gt" => '>',
                        "amp" => '&',
                        "apos" => '\'',
                        "quot" => '"',
                        _ => return Err(NotXml::DocumentType),
                    },
                };
                letter.to_string()
            }
            Event::Comment(_) | Event::PI(_) => {
                left_out += 1;
                continue;
            }
            Event::Decl(_) | Event::Empty(_) => continue,
            Event::DocType(_) => return Err(NotXml::DocumentType),
            Event::Eof => break,
        };
        if !more.chars().all(is_allowed) {
            return Err(NotXml::Syntax);
        }
        match open.last_mut() {
            Some(above) => match above.inside.last_mut() {
                Some(Inside::Text(text)) => text.push_str(&more),
                _ => above.inside.push(Inside::Text(more)),
            },
            None if more.chars().all(is_space) => {}
            None => return Err(NotXml::Syntax),
        }
    }
    if !open.is_empty() {
        return Err(NotXml::Syntax);
    }
    let root = root.ok_or(NotXml::Syntax)?;
    Ok(Document { root, left_out })
}

/// The few namespaces of a document, each kept once.
#[derive(Default)]
struct Names(Vec<Arc<str>>);

impl Names {
    fn shared(&mut self, name: ResolveResult) -> Result<Arc<str>, NotXml> {
        let name = match name {
            ResolveResult::Bound(name) => {
                std::str::from_utf8(name.0).map_err(|_| NotXml::Syntax)?
            }
            ResolveResult::Unbound => "",
            ResolveResult::Unknown(_) => return Err(NotXml::Syntax),
        };
        if let Some(known) = self.0.iter().find(|known| &***known == name) {
            return Ok(known.clone());
        }
        self.0.push(name.into());
        Ok(name.into())
    }
}

fn element(
    reader: &NsReader<&[u8]>,
    start: &BytesStart,
    names: &mut Names,
) -> Result<Element, NotXml> {
    let text = |bytes: &[u8]| {
        let text = std::str::from_utf8(bytes).map_err(|_| NotXml::Syntax);
        text.map(Box::<str>::from)
    };
    let (namespace, local) = reader.resolver().resolve_element(start.name());
    let mut read = Element {
        namespace: names.shared(namespace)?,
        name: text(local.as_ref())?,
        attributes: Vec::new(),
        inside: Vec::new(),
        at: 0..0,
    };
    for attribute in start.attributes() {
        let attribute = attribute.map_err(|_| NotXml::Syntax)?;
        if attribute.key.as_namespace_binding().is_some() {
            continue;
        }
        let (namespace, local) = reader.resolver().resolve_attribute(attribute.key);
        let value = attribute.normalized_value(XmlVersion::Implicit1_0);
        let value = value.map_err(|error| match error {
            quick_xml::Error::Escape(quick_xml::escape::EscapeError::UnrecognizedEntity(..)) => {
                NotXml::DocumentType
            }
            _ => NotXml::Syntax,
        })?;
        if !value.chars().all(is_allowed) {
            return Err(NotXml::Syntax);
        }
        read.attributes.push(Attribute {
            namespace: names.shared(namespace)?,
            name: text(local.as_ref())?,
            value: value.into(),
        });
    }
    Ok(read)
}

/// Writes an element of one namespace with everything inside; other namespaces are
/// declared where they begin.
pub fn write(element: &Element, above: &str, out: &mut String) {
    out.push('<');
    out.push_str(&element.name);
    if &*element.namespace != above {
        write_attribute("xmlns", &element.namespace, out);
    }
    for (at, attribute) in element.attributes.iter().enumerate() {
        let prefix = match &*attribute.namespace {
            "" => String::new(),
            XML_OWN => "xml:".to_owned(),
            other => {
                write_attribute(&format!("xmlns:n{at}"), other, out);
                format!("n{at}:")
            }
        };
        write_attribute(
            &format!("{prefix}{}", attribute.name),
            &attribute.value,
            out,
        );
    }
    if element.inside.is_empty() {
        out.push_str("/>");
        return;
    }
    out.push('>');
    for inside in &element.inside {
        match inside {
            Inside::Element(inside) => write(inside, &element.namespace, out),
            Inside::Text(text) => write_text(text, out),
        }
    }
    out.push_str("</");
    out.push_str(&element.name);
    out.push('>');
}

pub fn write_attribute(name: &str, value: &str, out: &mut String) {
    out.push(' ');
    out.push_str(name);
    out.push_str("=\"");
    for letter in value.chars() {
        match letter {
            '"' => out.push_str("&quot;"),
            // A reader turns a line end written plainly into a space.
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\t' => out.push_str("&#9;"),
            _ => write_letter(letter, out),
        }
    }
    out.push('"');
}

pub fn write_text(text: &str, out: &mut String) {
    for letter in text.chars() {
        match letter {
            '\r' => out.push_str("&#13;"),
            _ => write_letter(letter, out),
        }
    }
}

fn write_letter(letter: char, out: &mut String) {
    match letter {
        '<' => out.push_str("&lt;"),
        '>' => out.push_str("&gt;"),
        '&' => out.push_str("&amp;"),
        _ => out.push(letter),
    }
}
