// =============================================================================
// File: tentaflow-view/src/ink/mod.rs
// Purpose: Lines written by a program: letters, and how each of them looks. A
//          terminal and the log of a job are made of them.
// =============================================================================

mod read;

use crate::code::{bytes, letters};
use crate::node::{text, Node, Place};

pub use read::Reader;

pub const BOLD: u8 = 1;
pub const DIM: u8 = 2;
pub const ITALIC: u8 = 4;
pub const UNDER: u8 = 8;
pub const BLINK: u8 = 16;
/// The two colours change places.
pub const SWAP: u8 = 32;
pub const HIDDEN: u8 = 64;
pub const STRIKE: u8 = 128;

const LOOKS: [(u8, &str); 7] = [(BOLD, " is-bold"), (DIM, " is-dim"), (ITALIC, " is-italic"), (UNDER, " is-under"), (BLINK, " is-blink"), (HIDDEN, " is-hidden"), (STRIKE, " is-strike")];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shade {
    /// The one everything has.
    #[default]
    Own,
    /// Of the palette every terminal has: the first sixteen belong to the
    /// stylesheet, the others are the same everywhere.
    Nth(u8),
    Rgb(u8, u8, u8),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ink {
    pub fore: Shade,
    pub back: Shade,
    pub looks: u8,
}

impl Shade {
    fn css(self) -> Option<String> {
        let (r, g, b) = match self {
            Shade::Own => return None,
            Shade::Nth(nth @ 0..=15) => return Some(format!("var(--tv-ink-{nth})")),
            Shade::Nth(nth @ 16..=231) => {
                let nth = nth - 16;
                let level = |own: u8| if own == 0 { 0 } else { 55 + own * 40 };
                (level(nth / 36), level(nth / 6 % 6), level(nth % 6))
            }
            Shade::Nth(nth) => {
                let grey = 8 + (nth - 232) * 10;
                (grey, grey, grey)
            }
            Shade::Rgb(r, g, b) => (r, g, b),
        };
        Some(format!("#{r:02x}{g:02x}{b:02x}"))
    }
}

impl Ink {
    /// The way it comes from the server: looks, the two colours, and whether each
    /// of them is the one everything has.
    pub fn unpack(word: u32) -> Ink {
        let shade = |at: u32, own: u32| if word >> own & 1 == 1 { Shade::Own } else { Shade::Nth((word >> at & 0xff) as u8) };
        Ink { fore: shade(8, 24), back: shade(16, 25), looks: (word & 0xff) as u8 }
    }

    /// A gap in it cannot be seen.
    fn is_plain(self) -> bool {
        self.back == Shade::Own && self.looks & (SWAP | UNDER | STRIKE) == 0
    }

    fn node<M: 'static>(self, more: &str, says: &str) -> Node<M> {
        if self == Ink::default() && more.is_empty() {
            return text("", says);
        }
        let swaps = self.looks & SWAP != 0;
        let (fore, back) = if swaps { (self.back.css().or_else(|| Some("var(--tv-ink-paper)".into())), self.fore.css().or_else(|| Some("var(--tv-ink-own)".into()))) } else { (self.fore.css(), self.back.css()) };
        let mut class = String::from("tv-ink");
        class.extend(LOOKS.iter().filter(|(bit, _)| self.looks & bit != 0).map(|(_, name)| *name));
        if back.is_some() {
            class.push_str(" is-back");
        }
        class.push_str(more);
        let node = text(class, says);
        let node = match fore {
            Some(fore) => node.place(Place::Var("--ink", fore)),
            None => node,
        };
        match back {
            Some(back) => node.place(Place::Var("--back", back)),
            None => node,
        }
    }
}

/// Columns a letter takes: two for the letters of East Asia and small pictures.
pub fn wide(letter: char) -> usize {
    let own = letter as u32;
    let two = matches!(own, 0x1100..=0x115f | 0x2e80..=0x303e | 0x3041..=0x33ff | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xa000..=0xa4cf | 0xac00..=0xd7a3 | 0xf900..=0xfaff | 0xfe30..=0xfe6f | 0xff00..=0xff60 | 0xffe0..=0xffe6 | 0x1f300..=0x1f64f | 0x1f680..=0x1f6ff | 0x1f900..=0x1faff | 0x20000..=0x3fffd);
    let none = matches!(own, 0x300..=0x36f | 0x200b..=0x200f | 0xfe00..=0xfe0f | 0x20d0..=0x20ff);
    if two { 2 } else { usize::from(!none) }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    says: String,
    /// How many letters it has.
    long: usize,
    /// Where each look begins, in letters.
    inks: Vec<(usize, Ink)>,
}

impl Line {
    pub fn new(says: &str) -> Line {
        let mut own = Line::default();
        own.push(says, Ink::default());
        own
    }

    /// One look for every letter.
    pub fn of(says: &str, looks: impl IntoIterator<Item = Ink>) -> Line {
        let mut own = Line { says: says.to_owned(), long: letters(says), inks: Vec::new() };
        for (nth, ink) in looks.into_iter().take(own.long).enumerate() {
            own.begin(nth, ink);
        }
        own
    }

    pub fn says(&self) -> &str {
        &self.says
    }

    pub fn long(&self) -> usize {
        self.long
    }

    fn begin(&mut self, at: usize, ink: Ink) {
        if self.inks.last().map(|own| own.1) != Some(ink) {
            self.inks.push((at, ink));
        }
    }

    pub fn push(&mut self, says: &str, ink: Ink) {
        if !says.is_empty() {
            self.begin(self.long, ink);
            self.says.push_str(says);
            self.long += letters(says);
        }
    }

    /// Writes over what is there.
    pub fn put(&mut self, at: usize, says: &str, ink: Ink) {
        if at > self.long {
            let gap = " ".repeat(at - self.long);
            self.push(&gap, Ink::default());
        }
        if at == self.long {
            self.push(says, ink);
            return;
        }
        let end = self.between(at + letters(says), self.long);
        self.cut(at);
        self.push(says, ink);
        let mut from = 0;
        for (nth, (_, ink)) in end.inks.iter().enumerate() {
            let to = end.inks.get(nth + 1).map_or(end.long, |own| own.0);
            self.push(end.slice(from, to), *ink);
            from = to;
        }
    }

    /// Nothing stands from there on.
    pub fn cut(&mut self, at: usize) {
        if at < self.long {
            self.says.truncate(bytes(&self.says, at));
            self.long = at;
            self.inks.retain(|own| own.0 < at);
        }
    }

    pub fn slice(&self, from: usize, to: usize) -> &str {
        &self.says[bytes(&self.says, from)..bytes(&self.says, to)]
    }

    fn between(&self, from: usize, to: usize) -> Line {
        let mut own = Line::default();
        if from < to {
            for (nth, (at, ink)) in self.inks.iter().enumerate() {
                let end = self.inks.get(nth + 1).map_or(self.long, |own| own.0).min(to);
                if end > from && *at < to {
                    own.push(self.slice((*at).max(from), end), *ink);
                }
            }
        }
        own
    }

    /// Without the gaps at the end that nobody can see.
    pub fn trimmed(mut self) -> Line {
        let mut long = self.long;
        for letter in self.says.chars().rev() {
            let ink = self.inks.iter().rev().find(|own| own.0 < long).map_or(Ink::default(), |own| own.1);
            if letter != ' ' || !ink.is_plain() {
                break;
            }
            long -= 1;
        }
        self.cut(long);
        self
    }

    /// Columns up to the letter.
    pub fn columns(&self, at: usize) -> usize {
        if self.says.is_ascii() { at } else { self.says.chars().take(at).map(wide).sum() }
    }

    /// The letter that stands in the column.
    pub fn at_column(&self, column: usize) -> usize {
        if self.says.is_ascii() {
            return column;
        }
        let mut left = column;
        let nth = self.says.chars().position(|letter| {
            let own = wide(letter);
            let here = left < own;
            left = left.saturating_sub(own);
            here
        });
        nth.unwrap_or(self.long + left)
    }

    /// Rows it takes when so many columns fit in one.
    pub fn rows(&self, columns: usize) -> usize {
        if self.says.is_ascii() {
            return self.long.div_ceil(columns).max(1);
        }
        let (mut rows, mut at) = (1, 0);
        for own in self.says.chars().map(wide) {
            if at + own > columns {
                rows += 1;
                at = 0;
            }
            at += own;
        }
        rows
    }

    /// The line on the screen; `over` are letters that look like something else too.
    pub fn lit<M: 'static>(&self, over: &[(usize, usize, &'static str)]) -> Vec<Node<M>> {
        let mut cuts: Vec<usize> = self.inks.iter().map(|own| own.0).chain(over.iter().flat_map(|own| [own.0, own.1])).chain([0, self.long]).filter(|at| *at <= self.long).collect();
        cuts.sort_unstable();
        cuts.dedup();
        let mut all = Vec::new();
        let (mut ink, mut byte) = (0, 0);
        for pair in cuts.windows(2) {
            let (from, to) = (pair[0], pair[1]);
            while self.inks.get(ink + 1).is_some_and(|own| own.0 <= from) {
                ink += 1;
            }
            let look = self.inks.get(ink).filter(|own| own.0 <= from).map_or(Ink::default(), |own| own.1);
            let more: String = over.iter().filter(|own| own.0 <= from && to <= own.1).flat_map(|own| [" ", own.2]).collect();
            let end = byte + bytes(&self.says[byte..], to - from);
            let says = &self.says[byte..end];
            byte = end;
            if says.is_ascii() || says.chars().all(|letter| wide(letter) == 1) {
                all.push(look.node(&more, says));
                continue;
            }
            // A wide letter gets its two columns, whatever font it comes from.
            let mut plain = String::new();
            for letter in says.chars() {
                if wide(letter) == 2 {
                    if !plain.is_empty() {
                        all.push(look.node(&more, &std::mem::take(&mut plain)));
                    }
                    all.push(look.node(&format!("{more} is-wide"), &letter.to_string()));
                } else {
                    plain.push(letter);
                }
            }
            if !plain.is_empty() {
                all.push(look.node(&more, &plain));
            }
        }
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn red() -> Ink {
        Ink { fore: Shade::Nth(1), ..Ink::default() }
    }

    #[test]
    fn writes_over_letters_and_keeps_the_looks_around() {
        let mut line = Line::new("żółty kot");
        line.put(6, "pies", red());
        assert_eq!((line.says(), line.long()), ("żółty pies", 10));
        line.put(0, "ab", Ink::default());
        assert_eq!((line.says(), &line.inks[..]), ("abłty pies", &[(0, Ink::default()), (6, red())][..]));
        line.put(7, "X", Ink::default());
        assert_eq!((line.says(), line.inks.len()), ("abłty pXes", 4));
        line.put(12, "!", red());
        assert_eq!(line.says(), "abłty pXes  !");
        line.cut(7);
        assert_eq!((line.says(), line.inks.len()), ("abłty p", 2));
    }

    #[test]
    fn a_gap_with_a_colour_behind_it_stays() {
        let mut line = Line::new("ab   ");
        assert_eq!(line.clone().trimmed().says(), "ab");
        line.push("  ", Ink { back: Shade::Nth(4), ..Ink::default() });
        line.push("  ", Ink::default());
        assert_eq!(line.trimmed().long(), 7);
    }

    #[test]
    fn wide_letters_take_two_columns() {
        let line = Line::new("a漢b");
        assert_eq!((line.columns(2), line.at_column(1), line.at_column(2), line.at_column(3), line.at_column(6)), (3, 1, 1, 2, 5));
        assert_eq!((line.rows(4), line.rows(2), line.rows(80)), (1, 3, 1));
    }

    #[test]
    fn colours_of_every_terminal() {
        assert_eq!(Shade::Nth(196).css().as_deref(), Some("#ff0000"));
        assert_eq!(Shade::Nth(244).css().as_deref(), Some("#808080"));
        assert_eq!(Shade::Nth(4).css().as_deref(), Some("var(--tv-ink-4)"));
        assert_eq!(Ink::unpack(1 | 2 << 8 | 1 << 25), Ink { fore: Shade::Nth(2), back: Shade::Own, looks: BOLD });
        assert_eq!(Ink::unpack(3 << 24), Ink::default());
    }
}
