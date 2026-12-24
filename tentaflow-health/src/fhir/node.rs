// ===== File: fhir/node.rs - a resource as a tree, the same for JSON and XML =====

use super::definitions::{Definitions, Kind, Rule as Defined, Structure};
use super::primitive;
use super::problem::{Problem, Rule, Trail};

/// An element with its definition. The children stand in the order of the standard, the
/// repeated ones side by side.
#[derive(Debug, Clone)]
pub struct Node {
    pub(super) rule: &'static Defined,
    /// The definition `rule` is a part of.
    pub(super) home: &'static Structure,
    /// The type: `HumanName`, `string`, or the resource itself.
    pub(super) kind: &'static Structure,
    /// The text of a primitive value, as it was written.
    pub(super) value: Option<Box<str>>,
    pub(super) children: Vec<Node>,
}

impl Node {
    pub(super) fn new(
        home: &'static Structure,
        rule: &'static Defined,
        kind: &'static Structure,
    ) -> Self {
        Self {
            rule,
            home,
            kind,
            value: None,
            children: Vec::new(),
        }
    }

    /// A resource with nothing in it yet.
    pub(super) fn resource(kind: &'static Structure) -> Self {
        Self::new(kind, &kind.root, kind)
    }

    /// The name of the definition, `value` also for `valueQuantity`.
    pub fn name(&self) -> &'static str {
        &self.rule.name
    }

    /// The name in a document, `valueQuantity`.
    pub fn written_name(&self) -> String {
        if !self.rule.is_choice {
            return self.rule.name.to_string();
        }
        let mut kind = self.kind.name.chars();
        let first = kind.next().map(|first| first.to_ascii_uppercase());
        self.rule.name.chars().chain(first).chain(kind).collect()
    }

    pub fn kind(&self) -> &'static str {
        &self.kind.name
    }

    pub fn is_a_resource(&self) -> bool {
        self.kind.kind == Kind::Resource
    }

    pub fn is_primitive(&self) -> bool {
        self.kind.kind == Kind::Primitive
    }

    pub(super) fn is_a_number(&self) -> bool {
        matches!(
            self.kind(),
            "integer" | "decimal" | "positiveInt" | "unsignedInt"
        )
    }

    pub fn value(&self) -> Option<&str> {
        self.value.as_deref()
    }

    pub fn children(&self) -> &[Node] {
        &self.children
    }

    pub fn all<'a, 'n>(&'a self, name: &'n str) -> impl Iterator<Item = &'a Node> + use<'a, 'n> {
        self.children
            .iter()
            .filter(move |child| child.name() == name)
    }

    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|child| child.name() == name)
    }

    /// The text of a single value inside, such as `system` of an identifier.
    pub fn text(&self, name: &str) -> Option<&str> {
        self.child(name)?.value()
    }

    /// What may stand inside.
    pub(super) fn rules(&self) -> (&'static Structure, &'static [Defined]) {
        definitions_inside(self.home, self.rule, self.kind)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.value.is_none() && self.children.is_empty()
    }
}

/// The rules of R4 for what is inside an element; those of a primitive type leave out
/// its own value, which is not an element of a document.
pub(super) fn definitions_inside(
    home: &'static Structure,
    rule: &'static Defined,
    kind: &'static Structure,
) -> (&'static Structure, &'static [Defined]) {
    if kind.kind == Kind::Resource {
        return (kind, &kind.root.children);
    }
    Definitions::r4().inside(home, rule, &kind.name)
}

/// Puts a document into nodes and writes down what does not fit.
pub(super) struct Builder {
    pub problems: Vec<Problem>,
}

/// One element of a document: the definition it fits, its type, and the place among
/// its siblings it should have.
pub(super) struct Fit {
    pub at: usize,
    pub rule: &'static Defined,
    pub kind: &'static Structure,
}

impl Builder {
    pub fn new() -> Self {
        Self {
            problems: Vec::new(),
        }
    }

    pub fn wrong(&mut self, place: &Trail, rule: Rule) {
        self.problems.push(Problem::new(place, rule));
    }

    pub fn wrong_about(&mut self, place: &Trail, rule: Rule, about: impl Into<String>) {
        self.problems.push(Problem::about(place, rule, about));
    }

    /// The definition of an element by the name it has in a document.
    pub fn fit(
        &self,
        home: &'static Structure,
        rules: &'static [Defined],
        name: &str,
    ) -> Option<Fit> {
        rules.iter().enumerate().find_map(|(at, rule)| {
            let kind = match &rule.same_as {
                Some(path) if &*rule.name == name => {
                    let owner = Definitions::r4().of(&home.name).unwrap_or(home);
                    &owner.find(path)?.types.first()?.code
                }
                Some(_) => return None,
                None => &rule.type_in(name)?.code,
            };
            let kind = Definitions::r4().of(kind)?;
            Some(Fit { at, rule, kind })
        })
    }

    /// Takes a text as the value of a primitive element.
    pub fn give_value(&mut self, node: &mut Node, text: &str, place: &Trail) {
        if text.is_empty() {
            self.wrong(place, Rule::Empty);
            return;
        }
        // The definitions call the id of a resource a text, and so do they those of elements.
        let is_id = node.home.kind == Kind::Resource
            && node
                .rule
                .path
                .split_once('.')
                .is_some_and(|(_, inside)| inside == "id");
        let kind = if is_id {
            Definitions::r4().of("id").unwrap_or(node.kind)
        } else {
            node.kind
        };
        if !primitive::is_written_well(kind, text) {
            self.wrong_about(place, Rule::Format, &*kind.name);
        } else if text.trim().is_empty() {
            self.wrong_about(place, Rule::Advice, "a text has more than spaces");
        }
        node.value = Some(text.into());
    }
}
