// =============================================================================
// File: tentaflow-view/src/chart/outline.rs
// Purpose: Outlines of the shapes in a chart, written as in SVG. A line bends
//          between its points but never goes beyond them (Fritsch and Carlson),
//          so it shows nothing that was not measured.
// =============================================================================

use std::fmt::Write;

pub type Spot = (f64, f64);

/// How steep the line is in each point.
fn slopes(run: &[Spot]) -> Vec<f64> {
    let steep: Vec<f64> = run.windows(2).map(|two| (two[1].1 - two[0].1) / (two[1].0 - two[0].0).max(1e-9)).collect();
    (0..run.len())
        .map(|at| match (at.checked_sub(1).and_then(|before| steep.get(before)), steep.get(at)) {
            (Some(before), Some(after)) if before * after > 0.0 => {
                let (wide, next) = (run[at].0 - run[at - 1].0, run[at + 1].0 - run[at].0);
                let (one, two) = (2.0 * next + wide, next + 2.0 * wide);
                (one + two) / (one / before + two / after)
            }
            (Some(_), Some(_)) => 0.0,
            (Some(only), None) | (None, Some(only)) => *only,
            (None, None) => 0.0,
        })
        .collect()
}

fn bends(path: &mut String, run: &[Spot], back: bool) {
    let slopes = slopes(run);
    let mut one = |from: usize, to: usize| {
        let ((x0, y0), (x1, y1)) = (run[from], run[to]);
        let third = (x1 - x0) / 3.0;
        let _ = write!(path, "C{:.1} {:.1} {:.1} {:.1} {:.1} {:.1}", x0 + third, y0 + slopes[from] * third, x1 - third, y1 - slopes[to] * third, x1, y1);
    };
    if back {
        (1..run.len()).rev().for_each(|at| one(at, at - 1));
    } else {
        (1..run.len()).for_each(|at| one(at - 1, at));
    }
}

/// The parts of a line between the points that are missing.
pub fn runs<T: Copy>(spots: &[Option<T>]) -> Vec<(usize, Vec<T>)> {
    let mut all: Vec<(usize, Vec<T>)> = Vec::new();
    let mut open = false;
    for (at, spot) in spots.iter().enumerate() {
        match (spot, open) {
            (Some(spot), true) => all.last_mut().expect("an open run").1.push(*spot),
            (Some(spot), false) => all.push((at, vec![*spot])),
            _ => {}
        }
        open = spot.is_some();
    }
    all
}

/// The line itself. A point alone between two missing ones is a dot.
pub fn line(spots: &[Option<Spot>]) -> String {
    let mut path = String::new();
    for (_, run) in runs(spots) {
        let _ = write!(path, "M{:.1} {:.1}", run[0].0, run[0].1);
        if run.len() == 1 {
            path.push_str("h0.1");
        }
        bends(&mut path, &run, false);
    }
    path
}

/// What is between the line and the one below it.
pub fn area(spots: &[Option<Spot>], floor: &[f64]) -> String {
    let mut path = String::new();
    for (from, run) in runs(spots).into_iter().filter(|(_, run)| run.len() > 1) {
        let under: Vec<Spot> = run.iter().zip(&floor[from..]).map(|((x, _), y)| (*x, *y)).collect();
        let last = under[under.len() - 1];
        let _ = write!(path, "M{:.1} {:.1}", run[0].0, run[0].1);
        bends(&mut path, &run, false);
        let _ = write!(path, "L{:.1} {:.1}", last.0, last.1);
        bends(&mut path, &under, true);
        path.push('Z');
    }
    path
}

/// A part of a ring, 0 at the top and 1 after the whole way round. It is a line;
/// the stylesheet makes it thick.
pub fn arc(middle: Spot, radius: f64, from: f64, to: f64) -> String {
    let at = |share: f64| {
        let turn = (share - 0.25) * std::f64::consts::TAU;
        (middle.0 + radius * turn.cos(), middle.1 + radius * turn.sin())
    };
    // A whole ring would end where it begins, which is nothing at all.
    let (half, to) = ((from + to) / 2.0, to.min(from + 0.9999));
    let (a, b, c) = (at(from), at(half), at(to));
    format!("M{:.2} {:.2}A{radius} {radius} 0 0 1 {:.2} {:.2}A{radius} {radius} 0 0 1 {:.2} {:.2}", a.0, a.1, b.0, b.1, c.0, c.1)
}
