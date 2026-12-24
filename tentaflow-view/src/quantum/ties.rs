// =============================================================================
// File: tentaflow-view/src/quantum/ties.rs
// Purpose: What is entangled with what: an arc between two qubits is as thick as
//          what they know of each other, and as bright as it is entangled.
// =============================================================================

use crate::locale::Locale;
use crate::node::{boxed, text, Kind, Node, Place};

const ROW: f64 = 30.0;
const LEFT: f64 = 34.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tied {
    pub one: usize,
    pub two: usize,
    /// What they know of each other, in bits: up to 2.
    pub knows: f64,
    /// How much of it is entanglement: `0..1`.
    pub tied: f64,
}

pub fn ties<M: 'static>(locale: &Locale, wires: usize, all: &[Tied]) -> Node<M> {
    let mut all: Vec<Tied> = all.iter().copied().filter(|own| own.knows > 1e-3 && own.one != own.two).collect();
    all.sort_by(|a, b| a.knows.total_cmp(&b.knows));
    let y = |wire: usize| ROW * (wire as f64 + 0.5);
    let lines = all.iter().map(|own| {
        let (top, low) = (own.one.min(own.two), own.one.max(own.two));
        let wide = 26.0 + (low - top) as f64 * 24.0;
        let path = format!("M{LEFT} {:.1}C{:.1} {:.1} {:.1} {:.1} {LEFT} {:.1}", y(top), LEFT + wide, y(top) + 2.0, LEFT + wide, y(low) - 2.0, y(low));
        Node::new(Kind::Path, "tv-tied__arc").key((top * 1000 + low) as u64).place(Place::Shape { path, seen: false }).place(Place::Var("--wide", format!("{:.1}px", 1.5 + own.knows.min(2.0) * 3.2))).place(Place::Var("--much", format!("{:.0}%", own.tied.clamp(0.0, 1.0) * 100.0))).leaves(200)
    });
    let says = |own: &Tied| {
        boxed("tv-tied__one")
            .key((own.one.min(own.two) * 1000 + own.one.max(own.two)) as u64)
            .attr("role", "listitem")
            .leaves(140)
            .child(text("tv-tied__pair", format!("q{} · q{}", own.one.min(own.two), own.one.max(own.two))))
            .child(text("tv-tied__says", locale.with("q.tied.says", &[&locale.number(own.tied * 100.0, 0), &locale.number(own.knows, 2)])))
    };
    boxed("tv-tied")
        .place(Place::H(ROW * wires as f64))
        .child(Node::new(Kind::Drawing, "tv-tied__drawing").attr("aria-hidden", "true").all(lines))
        .all((0..wires).map(|wire| {
            let busy = all.iter().any(|own| own.one == wire || own.two == wire);
            boxed(if busy { "tv-tied__wire is-tied" } else { "tv-tied__wire" }).key(format!("w{wire}")).place(Place::Y(ROW * wire as f64)).child(text("tv-tied__name", format!("q{wire}"))).child(boxed("tv-tied__dot"))
        }))
        .child(if all.is_empty() { text("tv-tied__none", locale.t("q.apart")).key("none").leaves(140) } else { boxed("tv-tied__list").key("list").attr("role", "list").attr("aria-label", locale.t("q.ties")).leaves(140).all(all.iter().rev().take(wires.max(3)).map(says)) })
}
