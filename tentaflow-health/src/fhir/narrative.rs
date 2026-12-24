// ===== File: fhir/narrative.rs - the part of a resource written for people =====

use crate::xml::{self, Element, Inside, XHTML};

const ANYWHERE: [&str; 6] = ["class", "dir", "id", "lang", "style", "title"];

/// The elements and attributes `fhir-xhtml.xsd` lets in: formatted text, nothing that
/// runs, asks or loads another page.
fn attributes_of(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "abbr" | "acronym" | "address" | "b" | "bdo" | "big" | "br" | "caption" | "cite"
        | "code" | "dd" | "dfn" | "div" | "dl" | "dt" | "em" | "h1" | "h2" | "h3" | "h4" | "h5"
        | "h6" | "hr" | "i" | "kbd" | "li" | "ol" | "p" | "pre" | "samp" | "small" | "span"
        | "strong" | "sub" | "sup" | "tt" | "ul" | "var" => &[],
        "a" => &[
            "accesskey",
            "charset",
            "coords",
            "href",
            "hreflang",
            "name",
            "rel",
            "rev",
            "shape",
            "tabindex",
            "type",
        ],
        "area" => &[
            "accesskey",
            "alt",
            "coords",
            "href",
            "nohref",
            "shape",
            "tabindex",
        ],
        "blockquote" | "q" => &["cite"],
        "col" | "colgroup" => &["align", "char", "charoff", "span", "valign", "width"],
        "img" => &[
            "alt", "height", "ismap", "longdesc", "src", "usemap", "width",
        ],
        "map" => &["name"],
        "table" => &[
            "border",
            "cellpadding",
            "cellspacing",
            "frame",
            "rules",
            "summary",
            "width",
        ],
        "tbody" | "tfoot" | "thead" | "tr" => &["align", "char", "charoff", "valign"],
        "td" | "th" => &[
            "abbr", "align", "axis", "char", "charoff", "colspan", "headers", "rowspan", "scope",
            "valign",
        ],
        _ => return None,
    })
}

/// Whether a text is one `div` of XHTML, whatever stands in it, and can stand inside an
/// XML document as it is.
pub(super) fn is_a_div(text: &str) -> bool {
    !text.trim_start().starts_with("<?xml") && div(text).is_some()
}

/// Whether the `div` has only what a narrative may have, and says something.
pub(super) fn is_proper(text: &str) -> bool {
    div(text).is_some_and(|div| only_formats(&div) && says_something(&div))
}

fn div(text: &str) -> Option<Element> {
    let root = xml::read(text).ok()?.root;
    (&*root.name == "div" && &*root.namespace == XHTML).then_some(root)
}

fn only_formats(element: &Element) -> bool {
    let Some(allowed) = attributes_of(&element.name).filter(|_| &*element.namespace == XHTML)
    else {
        return false;
    };
    let is_allowed = |a: &xml::Attribute| {
        let name = &*a.name;
        // `xml:lang` and `xml:space` are the only ones in a namespace.
        let is_plain =
            a.namespace.is_empty() && (ANYWHERE.contains(&name) || allowed.contains(&name));
        is_plain || !a.namespace.is_empty() && matches!(name, "lang" | "space")
    };
    element.attributes.iter().all(is_allowed) && element.elements().all(only_formats)
}

fn says_something(element: &Element) -> bool {
    &*element.name == "img"
        || element.inside.iter().any(|inside| match inside {
            Inside::Text(text) => !text.chars().all(char::is_whitespace),
            Inside::Element(inside) => says_something(inside),
        })
}
