// =============================================================================
// File: tentaflow-view/src/chart/small.rs
// Purpose: Charts without an axis: the line beside a number, and how full a
//          thing is.
// =============================================================================

use crate::data::Tone;
use crate::node::{boxed, text, Kind, Node, Place, Str};

use super::outline;

/// The field a small line is drawn on; the stylesheet stretches it.
const WIDE: f64 = 100.0;
const HIGH: f64 = 28.0;

/// The shape of the last days in a row of a list. It has no numbers of its own,
/// so the number has to stand beside it. `label` says what it shows.
pub fn spark<M: 'static>(values: &[Option<f64>], tone: Tone, label: impl Into<Str>) -> Node<M> {
    let known = || values.iter().flatten();
    let (least, most) = known().fold((f64::INFINITY, f64::NEG_INFINITY), |(least, most), value| (least.min(*value), most.max(*value)));
    let reach = most - least;
    // Nothing happened: a line in the middle, not on the ground.
    let y = |value: f64| if reach > 0.0 { HIGH - 3.0 - (value - least) / reach * (HIGH - 6.0) } else { HIGH / 2.0 };
    let step = WIDE / values.len().saturating_sub(1).max(1) as f64;
    let spots: Vec<_> = values.iter().enumerate().map(|(at, value)| value.map(|value| (at as f64 * step, y(value)))).collect();
    let path = |class, path| Node::new(Kind::Path, class).place(Place::Shape { path, seen: true });
    let field = |class| Node::new(Kind::Drawing, class).attr("viewBox", format!("0 0 {WIDE} {HIGH}")).attr("preserveAspectRatio", "none");
    let last = values.last().copied().flatten().filter(|_| values.len() > 1);
    boxed("tv-spark")
        .attr("data-tone", tone.name())
        .attr("role", "img")
        .attr("aria-label", label)
        .child(field("tv-draw is-wash").child(path("tv-ground", outline::area(&spots, &vec![HIGH; spots.len()]))))
        .child(field("tv-draw").child(path("tv-line-of", outline::line(&spots))))
        .maybe(last.map(|value| boxed("tv-spark__end").place(Place::Var("--y", format!("{:.1}%", y(value) / HIGH * 100.0)))))
}

/// Part of the circle a gauge goes over, and where it begins.
const ROUND: f64 = 0.75;
const BEGINS: f64 = -0.375;
const GAUGE: f64 = 132.0;
const RADIUS: f64 = 57.0;

/// How much of the room is taken, 0 to 1. `limits` say from where it is no longer
/// good, and how bad it is there; the last one that was passed gives the colour,
/// and `says` has to tell it in words.
pub fn gauge<M: 'static>(share: f64, value: impl Into<Str>, says: impl Into<Str>, limits: &[(f64, Tone)]) -> Node<M> {
    let share = share.clamp(0.0, 1.0);
    let tone = limits.iter().filter(|(from, _)| share >= *from).map(|(_, tone)| *tone).next_back().unwrap_or(Tone::Accent);
    let (value, says) = (value.into(), says.into());
    let middle = (GAUGE / 2.0, GAUGE / 2.0);
    let arc = |from: f64, to: f64| Place::Shape { path: outline::arc(middle, RADIUS, BEGINS + from * ROUND, BEGINS + to * ROUND), seen: false };
    let marks = limits.iter().map(|(from, tone)| {
        let at = |radius: f64| {
            let turn = (BEGINS + from * ROUND - 0.25) * std::f64::consts::TAU;
            format!("{:.1} {:.1}", middle.0 + radius * turn.cos(), middle.1 + radius * turn.sin())
        };
        Node::new(Kind::Path, "tv-gauge__mark").attr("data-tone", tone.name()).place(Place::Shape { path: format!("M{}L{}", at(RADIUS + 5.0), at(RADIUS + 9.0)), seen: false })
    });
    boxed("tv-gauge")
        .attr("data-tone", tone.name())
        .attr("role", "meter")
        .attr("aria-valuemin", "0")
        .attr("aria-valuemax", "100")
        .attr("aria-valuenow", format!("{:.0}", share * 100.0))
        .attr("aria-valuetext", format!("{value}, {says}"))
        .child(
            Node::new(Kind::Drawing, "tv-draw")
                .child(Node::new(Kind::Path, "tv-gauge__way").place(arc(0.0, 1.0)))
                .child(Node::new(Kind::Path, if share > 0.0 { "tv-gauge__part" } else { "tv-gauge__part is-none" }).attr("pathLength", "100").place(arc(0.0, 1.0)).place(Place::Var("--share", format!("{:.1}", share * 100.0))))
                .all(marks),
        )
        .child(boxed("tv-gauge__in").child(text("tv-gauge__value", value)).child(text("tv-gauge__says", says)))
}
