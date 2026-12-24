// =============================================================================
// File: tentaflow-view/src/quantum/density.rs
// Purpose: The density matrix, as fields of a table or as towers of a town.
// =============================================================================

use std::fmt::Write;
use std::rc::Rc;

use super::state;
use crate::locale::Locale;
use crate::node::{boxed, text, Kind, Node, Place, Str};
use crate::parts;
use crate::run::{Control, Cx};

/// Above it a field is too small for its number.
const NUMBERS: usize = 8;

#[derive(Clone, Debug)]
pub enum DensityMsg {
    /// Row by row, each a complex number.
    Set(Rc<Vec<[f64; 2]>>),
    Town(bool),
    Other(bool),
}

pub struct Density {
    locale: Locale,
    all: Vec<[f64; 2]>,
    many: usize,
    town: bool,
    /// The imaginary part.
    other: bool,
}

impl Density {
    pub fn new(locale: Locale) -> Density {
        Density { locale, all: Vec::new(), many: 0, town: false, other: false }
    }

    fn value(&self, row: usize, column: usize) -> f64 {
        let value = self.all[row * self.many + column][usize::from(self.other)];
        if value.abs() < 5e-4 { 0.0 } else { value }
    }

    fn name(&self, at: usize) -> Str {
        state(at, self.many.trailing_zeros() as usize).into()
    }

    fn says(&self, row: usize, column: usize) -> String {
        format!("{} · {}: {}", self.name(row), self.name(column), self.locale.number(self.value(row, column), 3))
    }

    fn table(&self) -> Node<DensityMsg> {
        let many = self.many;
        let names = (0..many).map(|at| text("tv-density__name", self.name(at)).key(format!("c{at}")));
        let rows = (0..many).flat_map(|row| {
            std::iter::once(text("tv-density__name is-row", self.name(row)).key(format!("r{row}"))).chain((0..many).map(move |column| {
                let value = self.value(row, column);
                boxed(if value < 0.0 { "tv-density__cell is-less" } else { "tv-density__cell" })
                    .key((row * many + column) as u64)
                    .place(Place::Var("--much", format!("{:.0}%", value.abs().min(1.0).sqrt() * 92.0)))
                    .attr("title", self.says(row, column))
                    .maybe((many <= NUMBERS && value != 0.0).then(|| text("", self.locale.number(value, 2))))
            }))
        });
        boxed(if many > NUMBERS { "tv-density__table is-dense" } else { "tv-density__table" }).key("table").attr("role", "img").attr("aria-label", self.label()).place(Place::Var("--many", many.to_string())).leaves(140).child(boxed("")).all(names).all(rows)
    }

    fn label(&self) -> String {
        format!("{}, {}", self.locale.t("q.density"), self.locale.t(if self.other { "q.im" } else { "q.re" }))
    }

    /// Towers from the farthest to the nearest; what is less than nothing goes down.
    fn towers(&self) -> Node<DensityMsg> {
        let many = self.many as f64;
        let (wide, tall) = (244.0 / many, 74.0);
        let on = |row: f64, column: f64, up: f64| (((column - row) * wide / 2.0), ((column + row) - many) * wide / 4.0 - up);
        let mut all = vec![Node::new(Kind::Path, "tv-town__ground").key("ground").place(Place::Shape {
            path: {
                let mut path = String::new();
                for nth in 0..=self.many {
                    let nth = nth as f64;
                    let ((a, b), (c, d), (e, f), (g, h)) = (on(nth, 0.0, 0.0), on(nth, many, 0.0), on(0.0, nth, 0.0), on(many, nth, 0.0));
                    let _ = write!(path, "M{a:.1} {b:.1}L{c:.1} {d:.1}M{e:.1} {f:.1}L{g:.1} {h:.1}");
                }
                path
            },
            seen: false,
        })];
        let mut order: Vec<(usize, usize)> = (0..self.many).flat_map(|row| (0..self.many).map(move |column| (row, column))).collect();
        order.sort_by_key(|(row, column)| row + column);
        for (row, column) in order {
            let value = self.value(row, column);
            let (y, x, up) = (row as f64, column as f64, value * tall);
            let gap = 0.13;
            let corner = |row: f64, column: f64, up: f64| {
                let (x, y) = on(row, column, up);
                format!("{x:.1} {y:.1}")
            };
            let (near_y, near_x, far_y, far_x) = (y + 1.0 - gap, x + 1.0 - gap, y + gap, x + gap);
            let (high, low) = (up.max(0.0), up.min(0.0));
            let top = format!("M{}L{}L{}L{}Z", corner(far_y, far_x, high), corner(far_y, near_x, high), corner(near_y, near_x, high), corner(near_y, far_x, high));
            let left = format!("M{}L{}L{}L{}Z", corner(near_y, far_x, high), corner(near_y, near_x, high), corner(near_y, near_x, low), corner(near_y, far_x, low));
            let right = format!("M{}L{}L{}L{}Z", corner(near_y, near_x, high), corner(far_y, near_x, high), corner(far_y, near_x, low), corner(near_y, near_x, low));
            let at = row * self.many + column;
            let class = |own: &'static str| {
                let flat = if value == 0.0 { " is-flat" } else { "" };
                format!("tv-town__side {own}{}{flat}", if value < 0.0 { " is-less" } else { "" })
            };
            for (nth, (side, path)) in [("is-left", left), ("is-right", right), ("is-top", top)].into_iter().enumerate() {
                all.push(Node::new(Kind::Path, class(side)).key((at * 4 + nth) as u64).attr("title", self.says(row, column)).place(Place::Shape { path, seen: true }));
            }
        }
        let names = (0..self.many).filter(|_| self.many <= NUMBERS).flat_map(|at| {
            let ((a, b), (c, d)) = (on(at as f64 + 0.5, many + 0.16, 0.0), on(many + 0.16, at as f64 + 0.5, 0.0));
            [text("tv-town__name", self.name(at)).key(format!("r{at}")).place(Place::X(a)).place(Place::Y(b)), text("tv-town__name is-left", self.name(at)).key(format!("c{at}")).place(Place::X(c)).place(Place::Y(d))]
        });
        boxed("tv-town").key("town").attr("role", "img").attr("aria-label", self.label()).leaves(140).child(Node::new(Kind::Drawing, "tv-town__drawing").attr("viewBox", "-150 -145 300 236").all(all)).all(names)
    }
}

impl Control for Density {
    type Msg = DensityMsg;

    fn view(&self) -> Node<DensityMsg> {
        if self.many == 0 {
            return boxed("tv-density").child(text("tv-density__none", self.locale.t("q.density.none")));
        }
        boxed("tv-density")
            .child(parts::line([
                parts::switcher(self.locale.t("q.part").into(), [(None, self.locale.t("q.re").into(), !self.other, DensityMsg::Other(false)), (None, self.locale.t("q.im").into(), self.other, DensityMsg::Other(true))]),
                parts::switcher(self.locale.t("q.view").into(), [(None, self.locale.t("q.table").into(), !self.town, DensityMsg::Town(false)), (None, self.locale.t("q.town").into(), self.town, DensityMsg::Town(true))]),
            ]))
            .child(boxed("tv-density__in").child(if self.town { self.towers() } else { self.table() }))
    }

    fn update(&mut self, message: DensityMsg, cx: &mut Cx<DensityMsg>) {
        match message {
            DensityMsg::Set(all) => {
                let many = (all.len() as f64).sqrt().round() as usize;
                cx.draw = *all != self.all;
                // What is not a square of states is no matrix.
                if many.is_power_of_two() && many * many == all.len() && many > 1 {
                    (self.all, self.many) = (all.to_vec(), many);
                } else {
                    (self.all, self.many) = (Vec::new(), 0);
                }
            }
            DensityMsg::Town(town) => self.town = town,
            DensityMsg::Other(other) => self.other = other,
        }
    }
}
