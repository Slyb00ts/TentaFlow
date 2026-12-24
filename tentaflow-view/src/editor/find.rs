// =============================================================================
// File: tentaflow-view/src/editor/find.rs
// Purpose: The bar that looks for something: what is asked, where it was found,
//          and what comes in its place.
// =============================================================================

use super::pattern::{self, Fit, Pattern};
use super::text::Sheet;
use crate::node::Caret;

/// More are not counted.
pub const MOST: usize = 10_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub line: usize,
    pub from: usize,
    pub to: usize,
    groups: Fit,
}

#[derive(Default)]
pub struct Find {
    pub says: String,
    pub with: String,
    /// Big letters are not small ones.
    pub exact: bool,
    /// Only whole words.
    pub whole: bool,
    pub pattern: bool,
    pub open: bool,
    /// There is a second row, for what comes in the place.
    pub replaces: bool,
    pub hits: Vec<Hit>,
    /// What is asked is not a pattern.
    pub bad: bool,
}

impl Find {
    pub fn look(&mut self, sheet: &Sheet) {
        self.hits.clear();
        self.bad = false;
        if !self.open || self.says.is_empty() {
            return;
        }
        let asked = if self.pattern { self.says.clone() } else { quoted(&self.says) };
        let asked = if self.whole { format!("\\b(?:{asked})\\b") } else { asked };
        let Some(asked) = Pattern::new(&asked, !self.exact) else {
            self.bad = true;
            return;
        };
        // Most lines can be passed over without a walk.
        let small = self.says.to_lowercase();
        for nth in 0..sheet.len() {
            let line = sheet.line(nth);
            if !self.pattern && !(if self.exact { line.contains(&self.says) } else { line.to_lowercase().contains(&small) }) {
                continue;
            }
            let letters: Vec<char> = line.chars().collect();
            let mut at = 0;
            while let Some(groups) = asked.find(&letters, at) {
                let Some((from, to)) = groups[0] else { break };
                at = to.max(from + 1);
                if to > from {
                    self.hits.push(Hit { line: nth, from, to, groups });
                }
                if at > letters.len() || self.hits.len() >= MOST {
                    break;
                }
            }
            if self.hits.len() >= MOST {
                return;
            }
        }
    }

    /// The hit that is marked now.
    pub fn at(&self, from: Caret, to: Caret) -> Option<usize> {
        self.hits.iter().position(|hit| (hit.line, hit.from) == (from.line, from.at) && (hit.line, hit.to) == (to.line, to.at))
    }

    /// The nearest one behind the place, or before it; goes around the end.
    pub fn next(&self, from: Caret, to: Caret, back: bool) -> Option<&Hit> {
        if back {
            self.hits.iter().rev().find(|hit| (hit.line, hit.to) <= (from.line, from.at)).or(self.hits.last())
        } else {
            self.hits.iter().find(|hit| (hit.line, hit.from) >= (to.line, to.at)).or(self.hits.first())
        }
    }

    pub fn put(&self, hit: &Hit, sheet: &Sheet) -> String {
        if !self.pattern {
            return self.with.clone();
        }
        let line: Vec<char> = sheet.line(hit.line).chars().collect();
        pattern::fill(&self.with, &hit.groups, &line)
    }
}

fn quoted(says: &str) -> String {
    says.chars().flat_map(|letter| (!letter.is_alphanumeric() && letter != '\t' && letter.is_ascii_punctuation()).then_some('\\').into_iter().chain([letter])).collect()
}
