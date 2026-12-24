// =============================================================================
// File: tentaflow-view/src/find/mod.rs
// Purpose: The bar that looks for something in many lines: what is asked, where it
//          was found, and what comes in its place.
// =============================================================================

mod bar;
mod pattern;

use crate::node::{Caret, Key};
use crate::run::{Cx, Effect};
use pattern::{Fit, Pattern};

/// More are not counted.
pub const MOST: usize = 10_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub line: usize,
    pub from: usize,
    pub to: usize,
    groups: Fit,
}

/// How something is looked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    Exact,
    Whole,
    Pattern,
}

#[derive(Clone, Debug)]
pub enum FindMsg {
    Open { replaces: bool },
    Says(String),
    With(String),
    How(How),
    Next { back: bool },
    /// Puts the other words in the place of this hit, or of all of them.
    Put { all: bool },
    Shut,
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
    /// Looks through so many lines, of which those before `from` did not change.
    pub fn look<'a>(&mut self, from: usize, many: usize, line: impl Fn(usize) -> &'a str) {
        self.hits.truncate(self.hits.partition_point(|hit| hit.line < from));
        self.bad = false;
        if !self.open || self.says.is_empty() {
            self.hits.clear();
            return;
        }
        let asked = if self.pattern { self.says.clone() } else { quoted(&self.says) };
        let asked = if self.whole { format!("\\b(?:{asked})\\b") } else { asked };
        let Some(asked) = Pattern::new(&asked, !self.exact) else {
            self.bad = true;
            self.hits.clear();
            return;
        };
        // Most lines can be passed over without a walk.
        let small = self.says.to_lowercase();
        for nth in from..many {
            let line = line(nth);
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

    /// It opens with what is marked, unless that is what was found already.
    pub fn opens<M>(&mut self, marked: String, (from, to): (Caret, Caret), replaces: bool, cx: &mut Cx<M>) {
        let marked = if self.at(from, to).is_some() { String::new() } else { marked };
        (self.open, self.replaces) = (true, replaces);
        if !marked.is_empty() && !marked.contains('\n') {
            self.says = marked;
        }
        cx.effects.push(Effect::Focus { key: Key::from("asked"), select: true });
    }

    pub fn turn(&mut self, how: How) {
        let own = match how {
            How::Exact => &mut self.exact,
            How::Whole => &mut self.whole,
            How::Pattern => &mut self.pattern,
        };
        *own = !*own;
    }

    /// What comes in the place of the hit; `line` is the one it is in.
    pub fn put(&self, hit: &Hit, line: &str) -> String {
        if !self.pattern {
            return self.with.clone();
        }
        let line: Vec<char> = line.chars().collect();
        pattern::fill(&self.with, &hit.groups, &line)
    }
}

fn quoted(says: &str) -> String {
    says.chars().flat_map(|letter| (!letter.is_alphanumeric() && letter != '\t' && letter.is_ascii_punctuation()).then_some('\\').into_iter().chain([letter])).collect()
}
