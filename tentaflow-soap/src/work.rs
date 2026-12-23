//! How much one description or one message may cost.
//!
//! A small file can ask for an enormous amount of work: a group that uses
//! another one twice, thirty levels deep, a policy that refers to itself.
//! Everything that is built counts against one number, so no such trick has to
//! be known by its name.

use std::cell::Cell;

pub(crate) struct Work {
    left: Cell<usize>,
}

impl Work {
    pub fn new(units: usize) -> Self {
        Work {
            left: Cell::new(units),
        }
    }

    /// `false` once everything is spent, and from then on.
    pub fn spend(&self, units: usize) -> bool {
        self.left.set(self.left.get().saturating_sub(units));
        !self.is_spent()
    }

    /// A text that is copied.
    pub fn copy(&self, text: &str) -> bool {
        self.spend(1 + text.len() / 64)
    }

    pub fn is_spent(&self) -> bool {
        self.left.get() == 0
    }
}
