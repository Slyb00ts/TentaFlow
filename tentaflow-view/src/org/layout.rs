// =============================================================================
// File: tentaflow-view/src/org/layout.rs
// Purpose: Who stands where in the chart: everybody under the one they answer to,
//          in the middle over their own people. Those who have nobody of their
//          own stand one under another, so a chart of a hospital is not a
//          kilometre wide.
// =============================================================================

use std::fmt::Write;

/// Between two beside each other, and between one row and the next.
const GAP: f64 = 20.0;
const DOWN: f64 = 44.0;
/// A column hangs on a line this far from its cards.
const TWIG: f64 = 20.0;
const UNDER: f64 = 10.0;
const COLUMN_DOWN: f64 = 26.0;
/// Cards in one column.
const HIGH: usize = 7;
/// The outline of a branch is kept for every so many pixels.
const STEP: f64 = 12.0;
const ROUND: f64 = 8.0;

pub struct Card {
    pub wide: f64,
    pub high: f64,
    /// Empty space under it when another one stands below.
    pub after: f64,
    pub under: Vec<usize>,
    /// Those who help: beside the line that leads down, before everybody else.
    pub aside: Vec<usize>,
}

/// A branch, with its places counted from the middle of the top of its first card.
struct Branch {
    places: Vec<(usize, f64, f64)>,
    ways: Vec<(usize, [(f64, f64); 5])>,
    /// Those that hang on whoever is above, and how the line to each of them ends.
    tops: Vec<(usize, [(f64, f64); 2])>,
    left: Vec<f64>,
    right: Vec<f64>,
}

impl Branch {
    fn covers(&mut self, x0: f64, x1: f64, y0: f64, y1: f64) {
        let (from, to) = ((y0 / STEP) as usize, (y1 / STEP).ceil() as usize);
        if self.left.len() < to {
            self.left.resize(to, f64::INFINITY);
            self.right.resize(to, f64::NEG_INFINITY);
        }
        for own in from..to {
            self.left[own] = self.left[own].min(x0);
            self.right[own] = self.right[own].max(x1);
        }
    }

    fn takes(&mut self, other: Branch, dx: f64, dy: f64) {
        self.places.extend(other.places.into_iter().map(|(own, x, y)| (own, x + dx, y + dy)));
        self.ways.extend(other.ways.into_iter().map(|(own, way)| (own, way.map(|(x, y)| (x + dx, y + dy)))));
        for (nth, (left, right)) in other.left.iter().zip(&other.right).enumerate() {
            if left <= right {
                let y = dy + nth as f64 * STEP;
                self.covers(left + dx, right + dx, y, y + STEP);
            }
        }
    }

    /// Another one hangs under the first card, on a line that begins like this.
    fn hangs(&mut self, mut other: Branch, dx: f64, dy: f64, from: [(f64, f64); 2]) {
        for (own, end) in std::mem::take(&mut other.tops) {
            let [turn, at] = end.map(|(x, y)| (x + dx, y + dy));
            self.ways.push((own, [from[0], from[1], (dx, from[1].1), turn, at]));
        }
        self.takes(other, dx, dy);
    }
}

fn branch(own: usize, cards: &[Card]) -> Branch {
    let card = &cards[own];
    let mut all = Branch { places: vec![(own, 0.0, 0.0)], ways: Vec::new(), tops: vec![(own, [(0.0, 0.0); 2])], left: Vec::new(), right: Vec::new() };
    all.covers(-card.wide / 2.0, card.wide / 2.0, 0.0, card.high);
    let mut top = card.high;
    for pair in card.aside.chunks(2) {
        let y = top + UNDER + 8.0;
        for (nth, one) in pair.iter().enumerate() {
            let it = &cards[*one];
            let side = if nth == 0 { 1.0 } else { -1.0 };
            let x = side * (TWIG + it.wide / 2.0);
            all.places.push((*one, x, y));
            let (at, edge) = (y + it.high / 2.0, side * TWIG);
            all.ways.push((*one, [(0.0, card.high), (0.0, at), (edge, at), (edge, at), (edge, at)]));
            all.covers(x - it.wide / 2.0, x + it.wide / 2.0, y, y + it.high);
        }
        top = y + pair.iter().map(|one| cards[*one].high).fold(0.0, f64::max);
    }
    if card.under.is_empty() {
        return all;
    }
    // Whoever has nobody of their own stands with the others like that in a column;
    // the order stays, so a column may stand between two teams.
    let leaf = |one: &usize| cards[*one].under.is_empty() && cards[*one].aside.is_empty();
    let mut row: Vec<(f64, f64, Branch)> = Vec::new();
    for run in card.under.chunk_by(|one, next| leaf(one) && leaf(next)) {
        if !leaf(&run[0]) {
            row.push((0.0, 0.0, branch(run[0], cards)));
            continue;
        }
        let many = run.len().div_ceil(HIGH);
        for part in run.chunks(run.len().div_ceil(many)) {
            row.push(column(part, cards));
        }
    }
    if row.len() == 1 && leaf(&card.under[0]) {
        // One column alone hangs on a line from the card itself.
        let line = TWIG - card.wide / 2.0;
        let (_, _, it) = row.remove(0);
        all.hangs(it, line, top + COLUMN_DOWN, [(line, card.high), (line, top + COLUMN_DOWN / 2.0)]);
        return all;
    }
    let (y, bar) = (top + DOWN, top + DOWN / 2.0);
    let mut right: Vec<f64> = Vec::new();
    for (x, _, it) in &mut row {
        // As near to those on the left as their outlines allow.
        let near = it.left.iter().zip(&right).filter(|own| own.0.is_finite() && own.1.is_finite()).map(|(left, right)| right + GAP - left).fold(f64::NEG_INFINITY, f64::max);
        *x = if near.is_finite() { near } else { 0.0 };
        right.resize(right.len().max(it.right.len()), f64::NEG_INFINITY);
        for (own, r) in right.iter_mut().zip(&it.right) {
            *own = own.max(r + *x);
        }
    }
    let ends = |nth: usize| row[nth].0 + row[nth].1;
    let middle = (ends(0) + ends(row.len() - 1)) / 2.0;
    for (x, _, it) in row {
        all.hangs(it, x - middle, y, [(0.0, card.high), (0.0, bar)]);
    }
    all
}

/// Those without a team of their own, one under another beside their line. With it
/// comes how far the middle of the cards is from the line.
fn column(run: &[usize], cards: &[Card]) -> (f64, f64, Branch) {
    let mut all = Branch { places: Vec::new(), ways: Vec::new(), tops: Vec::new(), left: Vec::new(), right: Vec::new() };
    let wide = run.iter().map(|one| cards[*one].wide).fold(0.0, f64::max);
    let mut y = 0.0;
    for one in run {
        let it = &cards[*one];
        let at = y + it.high / 2.0;
        all.tops.push((*one, [(0.0, at), (TWIG, at)]));
        all.places.push((*one, TWIG + it.wide / 2.0, y));
        all.covers(0.0, TWIG + it.wide, y, y + it.high + it.after);
        y += it.high + it.after;
    }
    (0.0, TWIG + wide / 2.0, all)
}

/// A line with round corners. It has the same points however it goes, so one can
/// be seen to become another.
fn rounded(way: &[(f64, f64); 5]) -> String {
    let mut path = format!("M{:.1} {:.1}", way[0].0, way[0].1);
    for nth in 1..4 {
        let (from, at, to) = (way[nth - 1], way[nth], way[nth + 1]);
        let side = |other: (f64, f64)| {
            let far = (other.0 - at.0).hypot(other.1 - at.1);
            let share = (ROUND.min(far / 2.0) / far.max(1e-9)).min(0.5);
            (at.0 + (other.0 - at.0) * share, at.1 + (other.1 - at.1) * share)
        };
        let (a, b) = (side(from), side(to));
        let _ = write!(path, "L{:.1} {:.1}Q{:.1} {:.1} {:.1} {:.1}", a.0, a.1, at.0, at.1, b.0, b.1);
    }
    let _ = write!(path, "L{:.1} {:.1}", way[4].0, way[4].1);
    path
}

pub struct Laid {
    /// Middle of the top of every card that is seen.
    pub places: Vec<Option<(f64, f64)>>,
    /// The way from whom they answer to, for the same ones.
    pub ways: Vec<Option<[(f64, f64); 5]>>,
}

impl Laid {
    pub fn shift(&mut self, dx: f64, dy: f64) {
        for own in self.places.iter_mut().flatten() {
            *own = (own.0 + dx, own.1 + dy);
        }
        for own in self.ways.iter_mut().flatten() {
            *own = own.map(|(x, y)| (x + dx, y + dy));
        }
    }

    pub fn way(&self, own: usize) -> Option<String> {
        self.ways[own].as_ref().map(rounded)
    }
}

pub fn lay(tops: &[usize], cards: &[Card]) -> Laid {
    let mut laid = Laid { places: vec![None; cards.len()], ways: vec![None; cards.len()] };
    let mut x = 0.0;
    for (nth, own) in tops.iter().enumerate() {
        let one = branch(*own, cards);
        let left = one.left.iter().copied().fold(f64::INFINITY, f64::min);
        let right = one.right.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let at = if nth == 0 { 0.0 } else { x + GAP * 2.0 - left };
        for (own, dx, dy) in one.places {
            laid.places[own] = Some((at + dx, dy));
        }
        for (own, way) in one.ways {
            laid.ways[own] = Some(way.map(|(dx, dy)| (at + dx, dy)));
        }
        x = at + right;
    }
    laid
}
