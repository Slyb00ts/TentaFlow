// ===== File: fhir/fhirpath/mod.rs - the language the rules of FHIR are written in =====
//
// Only what the rules use, and a little more for people who write their own. What this
// file cannot count it says it cannot: an unknown function stops the reading of the
// expression, and a rule that takes too long or depends on something that is not in the
// document gives "not known", never "kept".

mod run;
mod tree;
mod words;

use std::cell::Cell;

pub use run::Item;

use super::node::Node;

/// How much counting a document is worth. It grows with the document, so a small one made
/// to keep a computer busy ends with "not checked" within a second or two. The limit on
/// elements a document may have bounds it from above, so no other bound is needed: one
/// lower than that left most rules of the published `dataelements` unchecked.
pub(super) fn steps_for(document: &Node) -> u64 {
    fn count(node: &Node) -> u64 {
        1 + node.children().iter().map(count).sum::<u64>()
    }
    10_000_000 + 750 * count(document)
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Unread {
    #[error("the expression cannot be read")]
    Expression,
    /// A function or a variable this program does not have.
    #[error("{0} is not supported")]
    Unknown(String),
}

/// Why an expression has no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NoAnswer {
    #[error("the rule takes too long to count")]
    TooLong,
    #[error("the rule asks about a resource that is not in the document")]
    NotInTheDocument,
    #[error("the rule cannot be applied to these values")]
    WrongValues,
}

#[derive(Debug, Clone)]
pub struct Expression(tree::Tree);

/// What an expression can reach besides the element it is about.
pub(super) struct Scope<'s, 'a> {
    /// The resource the element is in, a contained one also counts.
    pub resource: &'a Node,
    /// The resource that contains it.
    pub root: &'a Node,
    /// The whole document, where references may lead.
    pub document: &'a Node,
    /// How many steps are left for all the rules of the document.
    pub steps: &'s Cell<u64>,
}

impl Expression {
    pub fn read(text: &str) -> Result<Self, Unread> {
        tree::read(text).map(Self)
    }

    /// Everything it finds, counted from an element of a document.
    pub fn select<'a>(
        &self,
        focus: &'a Node,
        document: &'a Node,
    ) -> Result<Vec<Item<'a>>, NoAnswer> {
        let steps = Cell::new(steps_for(document));
        let scope = Scope {
            resource: document,
            root: document,
            document,
            steps: &steps,
        };
        run::Run::new(focus, &scope).all(&self.0)
    }

    /// Whether a rule is kept. As everywhere in FHIR, no answer at all is a "no".
    pub(super) fn holds(&self, focus: &Node, scope: &Scope) -> Result<bool, NoAnswer> {
        let mut run = run::Run::new(focus, scope);
        Ok(run.truth(&self.0)? == Some(true))
    }
}
