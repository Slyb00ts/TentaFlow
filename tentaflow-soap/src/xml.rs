//! A small tree to write a message from.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::schema::QName;

pub(crate) const XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";

/// Prefixes people know; every other namespace gets `n1`, `n2` and so on.
const PREFIXES: &[(&str, &str)] = &[
    (crate::message::SOAP_11, "soap"),
    (crate::message::SOAP_12, "soap"),
    (crate::addressing::NS, "wsa"),
    (crate::security::WSSE, "wsse"),
    (crate::security::WSU, "wsu"),
    (XSI, "xsi"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Node {
    Element(Element),
    Text(String),
    /// XML that was checked and is written as it is.
    Xml(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Element {
    pub name: QName,
    pub attributes: Vec<(QName, String)>,
    pub children: Vec<Node>,
}

impl Element {
    pub fn new(name: QName) -> Self {
        Element {
            name,
            attributes: Vec::new(),
            children: Vec::new(),
        }
    }

    pub fn of(ns: &str, local: &str) -> Self {
        Element::new(QName::new(ns, local))
    }

    pub fn with(mut self, child: Element) -> Self {
        self.children.push(Node::Element(child));
        self
    }

    pub fn text(mut self, text: impl Into<String>) -> Self {
        self.children.push(Node::Text(text.into()));
        self
    }

    pub fn attribute(mut self, ns: &str, local: &str, value: impl Into<String>) -> Self {
        self.attributes.push((QName::new(ns, local), value.into()));
        self
    }

    pub fn nil(self) -> Self {
        self.attribute(XSI, "nil", "true")
    }

    fn is_nil(&self) -> bool {
        self.attributes
            .iter()
            .any(|(name, _)| name.ns.as_deref() == Some(XSI) && name.local == "nil")
    }

    /// The document, with every namespace declared once, at the top.
    pub fn document(&self) -> String {
        let mut prefixes = BTreeMap::new();
        self.collect(&mut prefixes);
        let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>");
        self.write(&mut out, Some(&prefixes), true);
        out
    }

    /// The same content for the schema check: without namespaces, without
    /// ready-made XML and without the elements that say they are empty.
    pub fn plain(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, None, false);
        out
    }

    fn collect<'a>(&'a self, prefixes: &mut BTreeMap<&'a str, String>) {
        let names = std::iter::once(&self.name).chain(self.attributes.iter().map(|(name, _)| name));
        for ns in names.filter_map(|name| name.ns.as_deref()) {
            if ns == roxmltree::NS_XML_URI || prefixes.contains_key(ns) {
                continue;
            }
            let known = PREFIXES.iter().find(|(known, _)| *known == ns);
            let prefix = match known {
                Some((_, prefix)) => prefix.to_string(),
                None => format!("n{}", prefixes.len() + 1),
            };
            prefixes.insert(ns, prefix);
        }
        for child in &self.children {
            if let Node::Element(child) = child {
                child.collect(prefixes);
            }
        }
    }

    fn write(&self, out: &mut String, prefixes: Option<&BTreeMap<&str, String>>, top: bool) {
        let written = |name: &QName| match (prefixes, name.ns.as_deref()) {
            (Some(_), Some(roxmltree::NS_XML_URI)) => format!("xml:{}", name.local),
            (Some(prefixes), Some(ns)) => format!("{}:{}", prefixes[ns], name.local),
            _ => name.local.clone(),
        };
        let name = written(&self.name);
        let _ = write!(out, "<{name}");
        if let (true, Some(prefixes)) = (top, prefixes) {
            for (ns, prefix) in prefixes {
                let _ = write!(out, " xmlns:{prefix}=\"{}\"", escape(ns));
            }
        }
        for (name, value) in &self.attributes {
            let _ = write!(out, " {}=\"{}\"", written(name), escape(value));
        }
        let children = self.children.iter().filter(|child| match child {
            Node::Element(child) => prefixes.is_some() || !child.is_nil(),
            Node::Text(_) => true,
            Node::Xml(_) => prefixes.is_some(),
        });
        let mut empty = true;
        for child in children {
            if std::mem::take(&mut empty) {
                out.push('>');
            }
            match child {
                Node::Element(child) => child.write(out, prefixes, false),
                Node::Text(text) => out.push_str(&escape(text)),
                Node::Xml(xml) => out.push_str(xml),
            }
        }
        if empty {
            out.push_str("/>");
        } else {
            let _ = write!(out, "</{name}>");
        }
    }
}

/// Text or the value of an attribute. Characters XML has no way to write are
/// left out; the ends of lines survive the reading.
pub(crate) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\r' => out.push_str("&#13;"),
            '\n' => out.push_str("&#10;"),
            '\t' => out.push_str("&#9;"),
            '\0'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => {}
            other => out.push(other),
        }
    }
    out
}
