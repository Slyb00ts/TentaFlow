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
use std::time::Instant;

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

/// How often the clock is looked at: it costs more than a step.
const STEPS_BETWEEN_LOOKS: u32 = 1024;

/// What is left for the counting of one document: steps, and the time it was given.
pub(super) struct Budget {
    steps: Cell<u64>,
    until: Option<Instant>,
    unlooked: Cell<u32>,
    late: Cell<bool>,
}

impl Budget {
    pub fn new(steps: u64, until: Option<Instant>) -> Self {
        Self {
            steps: Cell::new(steps),
            until,
            // The first look is at once, so no time at all is no time.
            unlooked: Cell::new(STEPS_BETWEEN_LOOKS - 1),
            late: Cell::new(false),
        }
    }

    /// Takes the steps one part of an expression costs.
    pub fn spend(&self, count: u64) -> Result<(), NoAnswer> {
        if self.is_late() {
            return Err(NoAnswer::TooLong);
        }
        let left = self.steps.get().checked_sub(count + 1);
        self.steps.set(left.unwrap_or(0));
        left.map(|_| ()).ok_or(NoAnswer::TooLong)
    }

    /// Whether the time is over. Once it is, it stays over.
    pub fn is_late(&self) -> bool {
        let Some(until) = self.until else {
            return false;
        };
        if self.late.get() {
            return true;
        }
        let unlooked = self.unlooked.get() + 1;
        if unlooked < STEPS_BETWEEN_LOOKS {
            self.unlooked.set(unlooked);
            return false;
        }
        self.unlooked.set(0);
        self.late.set(Instant::now() >= until);
        self.late.get()
    }

    /// Whether the time ran out at some point, without looking at the clock again.
    pub fn was_late(&self) -> bool {
        self.late.get()
    }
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
    /// What is left for all the rules of the document.
    pub budget: &'s Budget,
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
        let budget = Budget::new(steps_for(document), None);
        let scope = Scope {
            resource: document,
            root: document,
            document,
            budget: &budget,
        };
        run::Run::new(focus, &scope).all(&self.0)
    }

    /// Whether a rule is kept. As everywhere in FHIR, no answer at all is a "no".
    pub(super) fn holds(&self, focus: &Node, scope: &Scope) -> Result<bool, NoAnswer> {
        let mut run = run::Run::new(focus, scope);
        Ok(run.truth(&self.0)? == Some(true))
    }
}
