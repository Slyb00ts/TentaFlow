// =============================================================================
// File: tentaflow-view/src/quantum/amplitudes.rs
// Purpose: The numbers a state is made of, the largest first: each with how likely
//          it is and the phase on a small dial.
// =============================================================================

use super::balls::Part;
use super::circuit::angle_says;
use super::{hue, state};
use crate::locale::Locale;
use crate::node::{boxed, text, Node, Place};

/// What is not nothing, the most likely first.
pub fn largest(parts: &[Part]) -> Vec<Part> {
    let mut all: Vec<Part> = parts.iter().copied().filter(|own| own.share() > 1e-12).collect();
    all.sort_by(|a, b| b.share().total_cmp(&a.share()).then(a.at.cmp(&b.at)));
    all
}

/// The balls of single qubits, worked out of the numbers of all of them.
pub fn balls(wires: usize, parts: &[Part]) -> Vec<[f64; 3]> {
    let all: std::collections::HashMap<usize, (f64, f64)> = parts.iter().map(|own| (own.at, (own.re, own.im))).collect();
    (0..wires)
        .map(|wire| {
            let mut ball = [0.0; 3];
            for own in parts {
                let is = own.at >> wire & 1 == 1;
                ball[2] += if is { -own.share() } else { own.share() };
                if let Some((re, im)) = all.get(&(own.at | 1 << wire)).filter(|_| !is) {
                    ball[0] += 2.0 * (own.re * re + own.im * im);
                    ball[1] += 2.0 * (own.re * im - own.im * re);
                }
            }
            ball
        })
        .collect()
}

pub fn amplitudes<M: 'static>(locale: &Locale, wires: usize, all: &[Part]) -> Node<M> {
    let head = ["q.state", "q.amplitude", "q.chance", "q.phase.name"].map(|key| text("tv-amps__head", locale.t(key)).attr("role", "columnheader"));
    let rows = all.iter().map(|own| {
        let (phase, share) = (own.phase(), own.share());
        let im = locale.number(own.im.abs(), 3);
        let number = format!("{} {} {im}i", locale.number(own.re, 3), if own.im < 0.0 { "−" } else { "+" });
        let hue = format!("{:.0}", hue(phase));
        let turn = format!("{:.1}deg", -phase.to_degrees());
        boxed("tv-amps__row")
            .key(own.at as u64)
            .attr("role", "row")
            .leaves(140)
            .child(text("tv-amps__state", format!("|{}⟩", state(own.at, wires))).attr("role", "cell"))
            .child(text("tv-amps__number", number).attr("role", "cell"))
            .child(
                boxed("tv-amps__share")
                    .attr("role", "cell")
                    .child(boxed("tv-amps__room").attr("aria-hidden", "true").child(boxed("tv-amps__bar").place(Place::Var("--much", format!("{:.2}%", share.min(1.0) * 100.0))).place(Place::Var("--hue", hue.clone()))))
                    .child(text("tv-amps__says", format!("{}%", locale.number(share * 100.0, if share < 0.0995 { 1 } else { 0 })))),
            )
            .child(boxed("tv-amps__phase").attr("role", "cell").child(boxed("tv-amps__dial").attr("aria-hidden", "true").place(Place::Var("--turn", turn)).place(Place::Var("--hue", hue))).child(text("", angle_says(phase))))
    });
    boxed("tv-amps").attr("role", "table").attr("aria-label", locale.t("q.amplitudes")).child(boxed("tv-amps__row is-head").key("head").attr("role", "row").all(head)).all(rows)
}
