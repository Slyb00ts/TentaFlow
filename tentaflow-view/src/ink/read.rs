// =============================================================================
// File: tentaflow-view/src/ink/read.rs
// Purpose: Reads what a program writes: colours, and the moves that write again over
//          what stands there already, the way a bar of progress does.
// =============================================================================

use super::{Ink, Line, Shade, BLINK, BOLD, DIM, HIDDEN, ITALIC, STRIKE, SWAP, UNDER};

/// Something that began and never ended is let go after so many letters.
const HELD: usize = 4096;

#[derive(Default)]
pub struct Reader {
    ink: Ink,
    /// The beginning of something that did not come whole.
    held: String,
    /// Where the next letter is written.
    row: usize,
    at: usize,
}

impl Reader {
    /// Everything that comes now stands under the lines there are.
    pub fn begin(&mut self, many: usize) {
        *self = Reader { row: many, ..Reader::default() };
    }

    /// The line and the letter where the next one is written.
    pub fn place(&self) -> (usize, usize) {
        (self.row, self.at)
    }

    /// The first lines are gone.
    pub fn forget(&mut self, many: usize) {
        self.row = self.row.saturating_sub(many);
    }

    /// Writes into the lines, never above `from`. Says the first one it touched.
    pub fn read(&mut self, says: &str, from: usize, lines: &mut Vec<Line>) -> usize {
        let whole;
        let mut left = if self.held.is_empty() {
            says
        } else {
            whole = std::mem::take(&mut self.held) + says;
            &whole
        };
        let mut touched = usize::MAX;
        while let Some(letter) = left.chars().next() {
            if letter != '\x1b' && !letter.is_control() {
                let end = left.find(|own: char| own.is_control()).unwrap_or(left.len());
                self.put(&left[..end], lines);
                touched = touched.min(self.row);
                left = &left[end..];
                continue;
            }
            if letter == '\x1b' {
                let Some((order, rest)) = cut(left) else {
                    if left.len() < HELD {
                        self.held = left.to_owned();
                    }
                    break;
                };
                if self.follow(order, from, lines) {
                    touched = touched.min(self.row);
                }
                left = rest;
                continue;
            }
            match letter {
                '\n' => {
                    // A line is there even when nothing was written in it.
                    if self.row >= lines.len() {
                        touched = touched.min(lines.len());
                        lines.resize(self.row + 1, Line::default());
                    }
                    lines[self.row] = std::mem::take(&mut lines[self.row]).trimmed();
                    self.row += 1;
                    self.at = 0;
                }
                '\r' => self.at = 0,
                '\x08' => self.at = self.at.saturating_sub(1),
                '\t' => {
                    let gap = 8 - self.at % 8;
                    self.put(&"        "[..gap], lines);
                    touched = touched.min(self.row);
                }
                _ => {}
            }
            left = &left[letter.len_utf8()..];
        }
        touched
    }

    fn put(&mut self, says: &str, lines: &mut Vec<Line>) {
        if self.row >= lines.len() {
            lines.resize(self.row + 1, Line::default());
        }
        lines[self.row].put(self.at, says, self.ink);
        self.at += crate::code::letters(says);
    }

    /// Does what the order says; `true` when letters are gone.
    fn follow(&mut self, order: &str, from: usize, lines: &mut Vec<Line>) -> bool {
        let Some(order) = order.strip_prefix("\x1b[") else { return false };
        let Some(last) = order.chars().last() else { return false };
        let own = &order[..order.len() - last.len_utf8()];
        let first = own.split(';').next().and_then(|own| own.parse::<usize>().ok());
        let by = first.unwrap_or(1).max(1);
        match last {
            'm' => self.colour(own),
            'A' | 'F' => self.row = self.row.saturating_sub(by).max(from.min(self.row)),
            'B' | 'E' => self.row = (self.row + by).min(lines.len().max(self.row)),
            'C' => self.at += by.min(1000),
            'D' => self.at = self.at.saturating_sub(by),
            'G' => self.at = by - 1,
            'K' | 'J' if self.row < lines.len() => {
                let line = &mut lines[self.row];
                match first.unwrap_or(0) {
                    0 => line.cut(self.at),
                    1 => line.put(0, &" ".repeat((self.at + 1).min(line.long())), Ink::default()),
                    _ => line.cut(0),
                }
                if last == 'J' && first.unwrap_or(0) == 0 {
                    lines.truncate(self.row + 1);
                }
                return true;
            }
            _ => {}
        }
        if matches!(last, 'E' | 'F') {
            self.at = 0;
        }
        false
    }

    fn colour(&mut self, says: &str) {
        let all: Vec<u16> = says.split([';', ':']).map(|own| own.parse().unwrap_or(0)).collect();
        let mut left = all.iter().copied();
        let ink = &mut self.ink;
        while let Some(own) = left.next() {
            match own {
                0 => *ink = Ink::default(),
                1 => ink.looks |= BOLD,
                2 => ink.looks |= DIM,
                3 => ink.looks |= ITALIC,
                4 => ink.looks |= UNDER,
                5 | 6 => ink.looks |= BLINK,
                7 => ink.looks |= SWAP,
                8 => ink.looks |= HIDDEN,
                9 => ink.looks |= STRIKE,
                22 => ink.looks &= !(BOLD | DIM),
                23 => ink.looks &= !ITALIC,
                24 => ink.looks &= !UNDER,
                25 => ink.looks &= !BLINK,
                27 => ink.looks &= !SWAP,
                28 => ink.looks &= !HIDDEN,
                29 => ink.looks &= !STRIKE,
                30..=37 => ink.fore = Shade::Nth((own - 30) as u8),
                40..=47 => ink.back = Shade::Nth((own - 40) as u8),
                90..=97 => ink.fore = Shade::Nth((own - 82) as u8),
                100..=107 => ink.back = Shade::Nth((own - 92) as u8),
                39 => ink.fore = Shade::Own,
                49 => ink.back = Shade::Own,
                38 | 48 => {
                    let byte = |own: Option<u16>| own.unwrap_or(0).min(255) as u8;
                    let shade = match left.next() {
                        Some(5) => Shade::Nth(byte(left.next())),
                        Some(2) => Shade::Rgb(byte(left.next()), byte(left.next()), byte(left.next())),
                        _ => return,
                    };
                    *(if own == 38 { &mut ink.fore } else { &mut ink.back }) = shade;
                }
                _ => {}
            }
        }
    }
}

/// An order and what stands after it. `None` when it is not whole yet.
fn cut(says: &str) -> Option<(&str, &str)> {
    let mut letters = says.char_indices().skip(1);
    let (_, kind) = letters.next()?;
    let end = match kind {
        '[' => letters.find(|(_, own)| ('\x40'..='\x7e').contains(own)).map(|(at, own)| at + own.len_utf8())?,
        // A title, an address: up to the sign that ends it.
        ']' | 'P' | '_' | '^' => {
            let bell = says.find('\x07').map(|at| at + 1);
            let sign = says[2..].find("\x1b\\").map(|at| at + 4);
            match (bell, sign) {
                (Some(a), Some(b)) => a.min(b),
                (a, b) => a.or(b)?,
            }
        }
        '(' | ')' | '#' => letters.next().map(|(at, own)| at + own.len_utf8())?,
        own => 1 + own.len_utf8(),
    };
    Some(says.split_at(end))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(all: &[&str]) -> Vec<String> {
        let (mut reader, mut lines) = (Reader::default(), Vec::new());
        for says in all {
            reader.read(says, 0, &mut lines);
        }
        lines.iter().map(|line| line.says().to_owned()).collect()
    }

    #[test]
    fn lines_and_what_writes_over_them() {
        assert_eq!(said(&["a\n\nb\n"]), ["a", "", "b"]);
        assert_eq!(said(&["a\r\nb"]), ["a", "b"]);
        assert_eq!(said(&["10%", "\r50%", "\r100%\n", "dalej"]), ["100%", "dalej"]);
        assert_eq!(said(&["abcdef\rxy\x1b[K"]), ["xy"]);
        assert_eq!(said(&["a\tb   \nc"]), ["a       b", "c"]);
        assert_eq!(said(&["ab\x08c"]), ["ac"]);
    }

    #[test]
    fn goes_up_to_lines_that_still_change() {
        let own = ["obraz 1: czeka\nobraz 2: czeka\n", "\x1b[2A\x1b[2Kobraz 1: gotowy\n\x1b[2Kobraz 2: gotowy\n", "koniec\n"];
        assert_eq!(said(&own), ["obraz 1: gotowy", "obraz 2: gotowy", "koniec"]);
        let (mut reader, mut lines) = (Reader::default(), vec![Line::new("sprzed kroku")]);
        reader.begin(1);
        reader.read("a\n\x1b[9Ab\n", 1, &mut lines);
        assert_eq!(lines.iter().map(Line::says).collect::<Vec<_>>(), ["sprzed kroku", "b"]);
    }

    #[test]
    fn colours_that_come_in_pieces() {
        let (mut reader, mut lines) = (Reader::default(), Vec::new());
        for says in ["\x1b", "[1;3", "1mźle\x1b[0m dobrze", "\x1b[38;5;208m!\x1b[38;2;1;2;3m?"] {
            reader.read(says, 0, &mut lines);
        }
        let red = Ink { fore: Shade::Nth(1), looks: BOLD, ..Ink::default() };
        let mut own = Line::default();
        own.push("źle", red);
        own.push(" dobrze", Ink::default());
        own.push("!", Ink { fore: Shade::Nth(208), ..Ink::default() });
        own.push("?", Ink { fore: Shade::Rgb(1, 2, 3), ..Ink::default() });
        assert_eq!(lines, [own]);
    }

    #[test]
    fn what_is_not_for_the_eye_is_not_shown() {
        assert_eq!(said(&["\x1b]0;tytuł\x07a\x1b]8;;http://x\x1b\\b\x1b]8;;\x1b\\\x1b[?25lc\x1b(Bd\x07"]), ["abcd"]);
        let held = format!("\x1b]{}", "x".repeat(HELD + 1));
        assert_eq!(said(&[&held, "a"]), ["a"]);
    }
}
