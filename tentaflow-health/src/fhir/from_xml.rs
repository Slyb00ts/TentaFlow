// ===== File: fhir/from_xml.rs - a resource from XML and back =====

use super::definitions::{Definitions, Structure};
use super::narrative;
use super::node::{Builder, Fit, Node};
use super::problem::{Problem, Rule, Trail};
use crate::xml::{self, Element, NotXml, XHTML};

pub const FHIR: &str = "http://hl7.org/fhir";
const SCHEMA_INSTANCE: &str = "http://www.w3.org/2001/XMLSchema-instance";

impl From<NotXml> for Problem {
    fn from(wrong: NotXml) -> Self {
        Self::new(
            "",
            match wrong {
                NotXml::TooLarge => Rule::TooLarge,
                NotXml::Syntax => Rule::NotXml,
                NotXml::DocumentType => Rule::DocumentType,
                NotXml::CharacterSet => Rule::CharacterSet,
            },
        )
    }
}

/// The resource, what does not fit, and how many comments were left out.
pub(super) fn read(text: &str) -> Result<(Node, Vec<Problem>, usize), Problem> {
    let text = text.trim_start_matches('\u{feff}');
    let document = xml::read(text)?;
    let root = &document.root;
    let not_one = || Problem::new("", Rule::NotAResource);
    if &*root.namespace != FHIR {
        return Err(not_one());
    }
    let kind = Definitions::r4().resource(&root.name).ok_or_else(not_one)?;
    let mut from = FromXml {
        text,
        builder: Builder::new(),
    };
    let mut node = Node::resource(kind);
    from.fill(&mut node, root, &Trail::start(&kind.name));
    Ok((node, from.builder.problems, document.left_out))
}

struct FromXml<'t> {
    text: &'t str,
    builder: Builder,
}

impl FromXml<'_> {
    fn fill(&mut self, node: &mut Node, element: &Element, trail: &Trail) {
        let (home, rules) = node.rules();
        if element.has_text() {
            self.builder.wrong(trail, Rule::Shape);
        }
        for attribute in &element.attributes {
            if &*attribute.namespace == SCHEMA_INSTANCE {
                continue;
            }
            let place = trail.to(&attribute.name);
            if &*attribute.name == "value" && node.is_primitive() {
                self.builder.give_value(node, &attribute.value, trail);
                continue;
            }
            let fit = self
                .builder
                .fit(home, rules, &attribute.name)
                .filter(|fit| fit.rule.is_attribute);
            let Some(fit) = fit.filter(|_| attribute.namespace.is_empty()) else {
                self.builder.wrong(&place, Rule::Unknown);
                continue;
            };
            let mut child = Node::new(home, fit.rule, fit.kind);
            self.builder
                .give_value(&mut child, &attribute.value, &place);
            node.children.push(child);
        }
        let mut last = 0;
        let mut out_of_order = false;
        let mut found: Vec<(Fit, &Element)> = Vec::new();
        for inside in element.elements() {
            let fit = self
                .builder
                .fit(home, rules, &inside.name)
                .filter(|fit| !fit.rule.is_attribute);
            let Some(fit) = fit else {
                self.builder.wrong(&trail.to(&inside.name), Rule::Unknown);
                continue;
            };
            let wanted = if fit.kind.name.as_ref() == "xhtml" {
                XHTML
            } else {
                FHIR
            };
            if &*inside.namespace != wanted {
                self.builder
                    .wrong(&trail.to(&inside.name), Rule::WrongNamespace);
                continue;
            }
            if fit.at < last {
                out_of_order = true;
                self.builder
                    .wrong(&trail.to(&inside.name), Rule::OutOfOrder);
            }
            last = last.max(fit.at);
            found.push((fit, inside));
        }
        if out_of_order {
            found.sort_by_key(|(fit, _)| fit.at);
        }
        let mut index = 0;
        for at in 0..found.len() {
            let (fit, inside) = &found[at];
            let is_next = at > 0 && std::ptr::eq(found[at - 1].0.rule, fit.rule);
            index = if is_next { index + 1 } else { 0 };
            let place = trail
                .to(&inside.name)
                .nth(fit.rule.is_list.then_some(index));
            self.child(node, home, fit, inside, &place);
        }
    }

    fn child(
        &mut self,
        above: &mut Node,
        home: &'static Structure,
        fit: &Fit,
        element: &Element,
        place: &Trail,
    ) {
        let mut node = Node::new(home, fit.rule, fit.kind);
        if node.kind() == "xhtml" {
            let text = self.narrative(element);
            self.builder.give_value(&mut node, &text, place);
        } else if node.is_a_resource() {
            let mut resources = element.elements();
            let (Some(resource), None) = (resources.next(), resources.next()) else {
                self.builder.wrong(place, Rule::NotAResource);
                return;
            };
            let kind = Definitions::r4().resource(&resource.name);
            let Some(kind) = kind.filter(|_| &*resource.namespace == FHIR) else {
                self.builder.wrong(place, Rule::NotAResource);
                return;
            };
            node.kind = kind;
            self.fill(&mut node, resource, place);
        } else {
            self.fill(&mut node, element, place);
        }
        if node.is_empty() {
            self.builder.wrong(place, Rule::Empty);
        }
        above.children.push(node);
    }

    /// The narrative as it was written, when it stands on its own without the document
    /// around it.
    fn narrative(&self, element: &Element) -> String {
        let written = self.text.get(element.at.clone()).unwrap_or_default();
        // A line end of two signs is one for XML and two for JSON.
        if !written.contains('\r') && narrative::is_a_div(written) {
            return written.to_owned();
        }
        let mut text = String::new();
        xml::write(element, "", &mut text);
        text
    }
}

pub(super) fn write(node: &Node, out: &mut String) {
    out.push('<');
    out.push_str(node.kind());
    xml::write_attribute("xmlns", FHIR, out);
    out.push('>');
    node.children
        .iter()
        .for_each(|child| write_element(child, out));
    out.push_str("</");
    out.push_str(node.kind());
    out.push('>');
}

fn write_element(node: &Node, out: &mut String) {
    if node.kind() == "xhtml" {
        // Read as XML when the resource was, so it is whole and stands on its own.
        out.push_str(node.value().unwrap_or_default());
        return;
    }
    let name = node.written_name();
    out.push('<');
    out.push_str(&name);
    let (attributes, elements): (Vec<&Node>, Vec<&Node>) = node
        .children
        .iter()
        .partition(|child| child.rule.is_attribute);
    for attribute in attributes {
        xml::write_attribute(attribute.name(), attribute.value().unwrap_or_default(), out);
    }
    if let Some(value) = node.value() {
        xml::write_attribute("value", value, out);
    }
    if elements.is_empty() && !node.is_a_resource() {
        out.push_str("/>");
        return;
    }
    out.push('>');
    if node.is_a_resource() {
        out.push('<');
        out.push_str(node.kind());
        out.push('>');
    }
    elements
        .into_iter()
        .for_each(|child| write_element(child, out));
    if node.is_a_resource() {
        out.push_str("</");
        out.push_str(node.kind());
        out.push('>');
    }
    out.push_str("</");
    out.push_str(&name);
    out.push('>');
}
