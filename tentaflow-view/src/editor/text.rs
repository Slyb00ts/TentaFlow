// =============================================================================
// File: tentaflow-view/src/editor/text.rs
// Purpose: Many lines of text: what they say, what stands around a place, what
//          belongs together. Places are counted in letters, never in bytes.
// =============================================================================

use crate::code::{self, Inside, Look, Tongue};
use crate::node::Caret;

/// A bracket is looked for so far.
const SIGHT: usize = 3000;
/// Longer lines are coloured only so far; nobody reads a packed file by colours.
const COLOURED: usize = 4000;

pub(super) fn bytes(line: &str, letters: usize) -> usize {
    if line.is_ascii() { letters.min(line.len()) } else { line.char_indices().nth(letters).map_or(line.len(), |(at, _)| at) }
}

pub(super) fn letters(line: &str) -> usize {
    if line.is_ascii() { line.len() } else { line.chars().count() }
}

pub struct Sheet {
    lines: Vec<String>,
    /// Lines ended the way of Windows, and they are given back so.
    returns: bool,
    /// What a line begins in, for as many lines as were asked about.
    begins: Vec<Inside>,
}

/// Where the text ends that begins here.
pub fn end_of(from: Caret, says: &str) -> Caret {
    match says.rfind('\n') {
        Some(last) => Caret { line: from.line + says.matches('\n').count(), at: letters(&says[last + 1..]) },
        None => Caret { at: from.at + letters(says), ..from },
    }
}

impl Sheet {
    pub fn new(says: &str) -> Sheet {
        let returns = says.contains("\r\n");
        let lines = says.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line).to_owned()).collect();
        Sheet { lines, returns, begins: Vec::new() }
    }

    pub fn says(&self) -> String {
        self.lines.join(if self.returns { "\r\n" } else { "\n" })
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn line(&self, nth: usize) -> &str {
        self.lines.get(nth).map_or("", String::as_str)
    }

    pub fn long(&self, nth: usize) -> usize {
        letters(self.line(nth))
    }

    pub fn end(&self) -> Caret {
        let line = self.lines.len() - 1;
        Caret { line, at: self.long(line) }
    }

    pub fn inside(&self, spot: Caret) -> Caret {
        if spot.line >= self.lines.len() { self.end() } else { Caret { at: spot.at.min(self.long(spot.line)), ..spot } }
    }

    pub fn between(&self, from: Caret, to: Caret) -> String {
        let cut = |line: usize, a: usize, b: usize| {
            let own = self.line(line);
            &own[bytes(own, a)..bytes(own, b)]
        };
        if from.line == to.line {
            return cut(from.line, from.at, to.at.max(from.at)).to_owned();
        }
        let mut says = cut(from.line, from.at, usize::MAX).to_owned();
        for line in from.line + 1..to.line {
            says.push('\n');
            says.push_str(self.line(line));
        }
        says.push('\n');
        says.push_str(cut(to.line, 0, to.at));
        says
    }

    /// Puts `says` in the place of what is between. Gives back what was there.
    pub fn replace(&mut self, from: Caret, to: Caret, says: &str) -> String {
        let had = self.between(from, to);
        let (first, last) = (self.line(from.line), self.line(to.line));
        let whole = format!("{}{says}{}", &first[..bytes(first, from.at)], &last[bytes(last, to.at)..]);
        if from.line == to.line && !says.contains('\n') {
            self.lines[from.line] = whole;
        } else {
            self.lines.splice(from.line..=to.line, whole.split('\n').map(str::to_owned));
        }
        self.begins.truncate(from.line + 1);
        had
    }

    // ---- colours ----------------------------------------------------------------

    /// Everything is coloured from the beginning again: it is another language.
    pub fn forget(&mut self) {
        self.begins.clear();
    }

    /// Finds out what the lines before this one leave open.
    pub fn reach(&mut self, tongue: &Tongue, line: usize) {
        if self.begins.is_empty() {
            self.begins.push(Inside::Nothing);
        }
        while self.begins.len() <= line.min(self.lines.len() - 1) {
            let nth = self.begins.len() - 1;
            let (_, next) = code::line(tongue, self.begins[nth], &self.lines[nth]);
            self.begins.push(next);
        }
    }

    pub fn colours(&self, tongue: &Tongue, nth: usize) -> Vec<(Look, &str)> {
        let own = self.line(nth);
        let cut = if own.len() > COLOURED { (0..=COLOURED).rev().find(|at| own.is_char_boundary(*at)).unwrap_or(0) } else { own.len() };
        let (mut parts, _) = code::line(tongue, self.begins.get(nth).copied().unwrap_or_default(), &own[..cut]);
        if cut < own.len() {
            parts.push((Look::Plain, &own[cut..]));
        }
        parts
    }

    // ---- what belongs together ------------------------------------------------------

    /// Letters before the first one that is not a gap; `None` for an empty line.
    pub fn margin(&self, nth: usize) -> Option<usize> {
        self.line(nth).chars().position(|letter| !letter.is_whitespace())
    }

    /// How far a line stands in, a tab as wide as it is drawn.
    pub fn depth(&self, nth: usize, tab: usize) -> Option<usize> {
        let mut wide = 0;
        for letter in self.line(nth).chars() {
            match letter {
                '\t' => wide += tab - wide % tab,
                letter if letter.is_whitespace() => wide += 1,
                _ => return Some(wide),
            }
        }
        None
    }

    /// The last line of what hangs on this one, when something does.
    pub fn hangs(&self, nth: usize, tab: usize) -> Option<usize> {
        let own = self.depth(nth, tab)?;
        let mut last = None;
        for line in nth + 1..self.lines.len() {
            match self.depth(line, tab) {
                Some(deep) if deep > own => last = Some(line),
                Some(_) => break,
                None => {}
            }
        }
        last
    }

    /// The bracket beside the place, and the one that closes or opens it.
    pub fn pair(&self, tongue: &Tongue, at: Caret) -> Option<(Caret, Caret)> {
        const OPEN: &str = "([{";
        const SHUT: &str = ")]}";
        // Brackets in a text or a remark are letters.
        let brackets = |line: usize| {
            let mut nth = 0;
            let mut all = Vec::new();
            for (look, part) in self.colours(tongue, line) {
                for letter in part.chars() {
                    if !matches!(look, Look::Text | Look::Remark) && (OPEN.contains(letter) || SHUT.contains(letter)) {
                        all.push((nth, letter));
                    }
                    nth += 1;
                }
            }
            all
        };
        let here = brackets(at.line);
        let own = [at.at.checked_sub(1), Some(at.at)].into_iter().flatten().find_map(|spot| here.iter().position(|(nth, _)| *nth == spot))?;
        let (spot, letter) = here[own];
        let from = Caret { line: at.line, at: spot };
        let mut deep = 0;
        let mut meets = |line: usize, all: Vec<(usize, char)>, opens: &str| {
            all.into_iter().find_map(|(nth, own)| {
                deep += if opens.contains(own) { 1 } else { -1 };
                (deep == 0).then_some(Caret { line, at: nth })
            })
        };
        if OPEN.contains(letter) {
            let last = (at.line + SIGHT).min(self.lines.len() - 1).min(self.begins.len().max(at.line + 1) - 1);
            let end = (at.line..=last).find_map(|line| {
                let all = if line == at.line { here[own..].to_vec() } else { brackets(line) };
                meets(line, all, OPEN)
            })?;
            Some((from, end))
        } else {
            let begin = (at.line.saturating_sub(SIGHT)..=at.line).rev().find_map(|line| {
                let all = if line == at.line { here[..=own].to_vec() } else { brackets(line) };
                meets(line, all.into_iter().rev().collect(), SHUT)
            })?;
            Some((begin, from))
        }
    }
}
