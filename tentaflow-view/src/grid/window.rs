// =============================================================================
// File: tentaflow-view/src/grid/window.rs
// Purpose: Which part of a long list is on the screen, and which drawn row a
//          line of it takes over. Only the visible rows exist.
// =============================================================================

use std::collections::HashMap;
use std::ops::Range;

use crate::data::Id;

/// A browser cannot scroll a taller node. Above it the scrolled way is the same,
/// it only stands for more.
const TALLEST: f64 = 12_000_000.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Window {
    /// Top of the visible part, in the full height of the rows.
    pub top: f64,
    /// The same for the surface, in the height it can scroll.
    scrolled: f64,
    /// Rows stand at their distance from here. Numbers of many millions are not
    /// exact enough for a surface to place a row by them.
    base: f64,
}

/// So far from the base new places are given to all rows.
const FAR: f64 = 100_000.0;

impl Window {
    pub fn canvas(full: f64) -> f64 {
        full.min(TALLEST)
    }

    /// The surface was scrolled to `scrolled`; `seen` is the visible height.
    pub fn moved(&mut self, scrolled: f64, full: f64, seen: f64) {
        let scrolled = scrolled.max(0.0);
        if full <= TALLEST {
            self.top = scrolled;
        } else {
            let (way, rows) = (TALLEST - seen, full - seen);
            let step = scrolled - self.scrolled;
            // A wheel moves by rows, dragging the bar moves by the share of the whole.
            self.top = if step.abs() < seen * 1.5 && scrolled > 0.0 && scrolled < way - 1.0 {
                (self.top + step).clamp(0.0, rows)
            } else {
                (scrolled / way * rows).clamp(0.0, rows)
            };
        }
        self.scrolled = scrolled;
        self.near();
    }

    fn near(&mut self) {
        if (self.top - self.base).abs() > FAR {
            self.base = self.top.floor();
        }
    }

    /// Where a row whose top is at `y` of the full height stands in the sheet.
    pub fn drawn(&self, y: f64) -> f64 {
        y - self.base
    }

    /// Where the sheet with the rows stands in the visible part.
    pub fn sheet(&self) -> f64 {
        self.base - self.top
    }

    /// How far the surface has to scroll so that `top` is the first visible height.
    pub fn go(&mut self, top: f64, full: f64, seen: f64) -> f64 {
        let top = top.clamp(0.0, (full - seen).max(0.0));
        self.scrolled = if full <= TALLEST { top } else { (top / (full - seen) * (TALLEST - seen)).round() };
        self.top = top;
        self.near();
        self.scrolled
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Holder {
    Row(Id),
    /// A line that is still being read.
    Blank(usize),
}

/// A drawn row stays with its line for as long as the line is on the screen, and
/// goes to a line that comes in after that. The nodes in it are used again.
#[derive(Debug, Default)]
pub struct Slots {
    held: HashMap<Holder, u64>,
    free: Vec<u64>,
    next: u64,
}

impl Slots {
    /// `fresh`: a line that comes in gets a new row, so it can fade in instead of
    /// flying over from the place of the old one.
    pub fn settle(&mut self, lines: &[Holder], fresh: bool) {
        let gone: Vec<Holder> = self.held.keys().filter(|holder| !lines.contains(holder)).cloned().collect();
        for holder in gone {
            if let Some(slot) = self.held.remove(&holder) {
                if !fresh {
                    self.free.push(slot);
                }
            }
        }
        if fresh {
            self.free.clear();
        }
        self.free.sort_unstable_by(|a, b| b.cmp(a));
        for holder in lines {
            if !self.held.contains_key(holder) {
                let slot = self.free.pop().unwrap_or_else(|| {
                    self.next += 1;
                    self.next
                });
                self.held.insert(holder.clone(), slot);
            }
        }
        self.free.truncate(8);
    }

    pub fn of(&self, holder: &Holder) -> u64 {
        self.held.get(holder).copied().unwrap_or(0)
    }
}

/// Lines `top..top + seen` with a few more on both sides, for a fast wheel.
pub fn around(first: usize, last: usize, extra: usize, all: usize) -> Range<usize> {
    first.saturating_sub(extra).min(all)..(last + 1 + extra).min(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_very_long_list_is_scrolled_to_its_last_row() {
        let (full, seen) = (36_000_000.0, 600.0);
        let mut window = Window::default();
        window.moved(TALLEST - seen, full, seen);
        assert_eq!(window.top, full - seen);
        assert_eq!(window.drawn(full - 36.0) + window.sheet(), seen - 36.0);
        window.moved(TALLEST - seen - 120.0, full, seen);
        assert_eq!(window.top, full - seen - 120.0, "a wheel moves by rows, not by shares");
        window.moved(0.0, full, seen);
        assert_eq!(window.top, 0.0);
        let scrolled = window.go(18_000_000.0, full, seen);
        window.moved(scrolled, full, seen);
        assert!((window.top - 18_000_000.0).abs() < 1.0);
    }

    #[test]
    fn a_row_keeps_its_place_and_a_new_one_takes_a_free_one() {
        let row = |id| Holder::Row(Id::Number(id));
        let mut slots = Slots::default();
        slots.settle(&[row(1), row(2), row(3)], false);
        let (one, two) = (slots.of(&row(1)), slots.of(&row(2)));
        slots.settle(&[row(2), row(3), row(4)], false);
        assert_eq!(slots.of(&row(2)), two);
        assert_eq!(slots.of(&row(4)), one);
        slots.settle(&[row(2), row(5)], true);
        assert!(![1, 2, 3].contains(&slots.of(&row(5))));
    }
}
