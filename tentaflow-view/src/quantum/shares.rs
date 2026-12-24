// =============================================================================
// File: tentaflow-view/src/quantum/shares.rs
// Purpose: A bar for every state: how often it comes, or how often it came, with
//          its phase as a colour, what it should have been and how sure it is.
// =============================================================================

use super::circuit::angle_says;
use super::hue;
use crate::locale::Locale;
use crate::node::{boxed, text, Node, Place, Str};

/// More bars than this do not have a number over each.
const NUMBERS: usize = 8;
/// Less than this is read as nothing.
const NONE: f64 = 5e-4;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Share {
    /// Bars stand in this order.
    pub at: usize,
    pub name: Str,
    /// `0..1`.
    pub share: f64,
    pub phase: Option<f64>,
    pub ideal: Option<f64>,
    /// Up and down from it.
    pub error: Option<f64>,
    /// How many times it was measured.
    pub times: Option<u64>,
}

impl Share {
    pub fn new(at: usize, name: impl Into<Str>, share: f64) -> Share {
        Share { at, name: name.into(), share, ..Share::default() }
    }
}

/// The bars that are shown, and how many more there are.
pub struct Shares {
    pub all: Vec<Share>,
    pub left: usize,
}

impl Shares {
    /// The largest ones, in the order of their states, so that a bar stays where it
    /// is while it grows.
    pub fn of(mut all: Vec<Share>, most: usize) -> Shares {
        let left = all.len().saturating_sub(most);
        all.sort_by(|a, b| b.share.total_cmp(&a.share).then(a.at.cmp(&b.at)));
        all.truncate(most);
        all.sort_by_key(|own| own.at);
        Shares { all, left }
    }
}

pub fn shares<M: 'static>(locale: &Locale, label: &str, own: &Shares) -> Node<M> {
    let top = own.all.iter().map(|own| own.share.max(own.ideal.unwrap_or(0.0)) + own.error.unwrap_or(0.0)).fold(0.0, f64::max).max(1e-9);
    // A top that people can read, and half of it too.
    let top = [0.02, 0.04, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.8, 1.0].into_iter().find(|own| *own >= top * 0.999).unwrap_or(1.0);
    let many = own.all.len();
    let percent = |share: f64| format!("{}%", locale.number(share * 100.0, usize::from((NONE..0.0995).contains(&share))));
    let high = |share: f64| format!("{:.2}%", (share / top * 100.0).clamp(0.0, 100.0));
    let ideal = own.all.iter().any(|own| own.ideal.is_some());
    boxed(if many > 8 { "tv-odds is-many" } else { "tv-odds" })
        .attr("role", "list")
        .attr("aria-label", label)
        .child(
            boxed("tv-odds__field").place(Place::Var("--many", many.max(1).to_string())).child(boxed("tv-odds__lines").attr("aria-hidden", "true").all([1.0, 0.5].map(|part| boxed("tv-odds__line").place(Place::Var("--at", format!("{:.0}%", part * 100.0))).child(text("tv-odds__mark", percent(top * part)))))).all(own.all.iter().map(|one| {
                let mut says = format!("{}: {}", one.name, percent(one.share));
                if let Some(times) = one.times {
                    says.push_str(&format!(", {}", locale.count("q.times", times as usize)));
                }
                if let Some(error) = one.error {
                    says.push_str(&format!(" ± {}", percent(error)));
                }
                if let Some(ideal) = one.ideal {
                    says.push_str(&format!(", {} {}", locale.t("q.ideal"), percent(ideal)));
                }
                if let Some(phase) = one.phase.filter(|_| one.share > 1e-9) {
                    says.push_str(&format!(", {} {}", locale.t("q.phase"), angle_says(phase)));
                }
                let bar = boxed(if one.phase.is_some() { "tv-odds__bar is-phase" } else { "tv-odds__bar" }).place(Place::Var("--high", high(one.share))).place(Place::Var("--hue", format!("{:.0}", hue(one.phase.unwrap_or(0.0)))));
                let number = (many <= NUMBERS && one.share >= NONE).then(|| text("tv-odds__number", percent(one.share)).key("number").leaves(120).place(Place::Var("--high", high((one.share + one.error.unwrap_or(0.0)).max(one.ideal.unwrap_or(0.0))))));
                let error = one.error.map(|error| boxed("tv-odds__error").place(Place::Var("--low", high((one.share - error).max(0.0)))).place(Place::Var("--high", high(one.share + error))));
                let mark = one.ideal.map(|own| boxed("tv-odds__ideal").place(Place::Var("--high", high(own))));
                boxed("tv-odds__one")
                    .key(one.at as u64)
                    .attr("role", "listitem")
                    .attr("title", says.clone())
                    .attr("aria-label", says)
                    .leaves(200)
                    .child(boxed("tv-odds__room").child(bar).maybe(mark).maybe(error).maybe(number))
                    .child(text("tv-odds__name", one.name.clone()))
            })),
        )
        .maybe((ideal || own.left > 0).then(|| boxed("tv-odds__foot").maybe(ideal.then(|| boxed("tv-odds__key").child(boxed("tv-odds__sign")).child(text("", locale.t("q.ideal"))))).maybe((own.left > 0).then(|| text("", locale.with("q.left", &[&own.left.to_string()]))))))
}

/// Which colour is which phase.
pub fn wheel<M: 'static>(locale: &Locale) -> Node<M> {
    boxed("tv-phase").child(text("", locale.t("q.wheel"))).child(boxed("tv-phase__scale").attr("aria-hidden", "true").child(boxed("tv-phase__strip")).all(["0", "π/2", "π", "3π/2", "2π"].map(|says| text("tv-phase__at", says))))
}
