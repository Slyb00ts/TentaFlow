// =============================================================================
// File: tentaflow-view/src/gauges.rs
// Purpose: The bar over a screen that shows how fast something goes: cells of one
//          width, each a number with its name, one of them large, with the way it
//          went lately and more about it under the pointer.
// =============================================================================

use crate::node::{boxed, icon, text, Kind, Node, Place, Str};
use crate::prose;

/// The field of the small chart.
const WIDE: f64 = 64.0;
const HIGH: f64 = 22.0;

/// One number of the bar.
#[derive(Clone, Debug, Default)]
pub struct Gauge {
    pub label: String,
    pub glyph: Option<&'static str>,
    /// What it is about, after the name; left out where there is no room.
    pub scope: String,
    pub value: String,
    pub unit: String,
    /// One line under the number, with `**strong**` words.
    pub under: String,
    pub values: Vec<f64>,
    /// More about it: a text with `**strong**` words, and lines of a name and a value.
    pub about: String,
    pub rows: Vec<(Str, Str)>,
    pub main: bool,
    /// The first to go where there is no room for all.
    pub may_go: bool,
}

impl Gauge {
    pub fn new(label: &str, value: &str, unit: &str) -> Gauge {
        Gauge { label: label.into(), value: value.into(), unit: unit.into(), ..Gauge::default() }
    }

    fn strong<M: 'static>(class: &'static str, says: &str) -> Node<M> {
        boxed(class).all(prose::runs(says, false).into_iter().map(|run| text(if run.strong { "is-strong" } else { "" }, run.text)))
    }

    /// The last values, their average across, and a dot on the last one.
    fn chart<M: 'static>(&self) -> Node<M> {
        let shape = |class: &'static str, path: String| Node::new(Kind::Path, class).place(Place::Shape { path, seen: false });
        let drawing = Node::new(Kind::Drawing, "tv-pace__way").attr("viewBox", format!("0 0 {WIDE} {HIGH}")).attr("aria-hidden", "true");
        if self.values.is_empty() {
            return drawing.child(shape("is-average", format!("M0 {0}H{WIDE}", HIGH / 2.0)));
        }
        let average = self.values.iter().sum::<f64>() / self.values.len() as f64;
        let least = self.values.iter().copied().fold(average, f64::min);
        let most = self.values.iter().copied().fold(average, f64::max);
        // Small changes do not look like large ones.
        let span = (most - least).max(8.0);
        let y = |value: f64| HIGH - 3.0 - (value - least) / span * (HIGH - 6.0);
        let step = if self.values.len() > 1 { WIDE / (self.values.len() - 1) as f64 } else { 0.0 };
        let points: Vec<String> = self.values.iter().enumerate().map(|(at, value)| format!("{:.1} {:.1}", at as f64 * step, y(*value))).collect();
        let last = (step * (self.values.len() - 1) as f64, y(self.values[self.values.len() - 1]));
        drawing
            .child(shape("is-average", format!("M0 {0:.1}H{WIDE}", y(average))))
            .child(shape("is-way", format!("M{}", points.join("L"))))
            .child(shape("is-now", format!("M{:.1} {:.1}m-2.4 0a2.4 2.4 0 1 0 4.8 0a2.4 2.4 0 1 0-4.8 0", last.0, last.1)))
    }

    pub fn node<M: 'static>(self) -> Node<M> {
        let class = format!("tv-pace{}{}", if self.main { " is-main" } else { "" }, if self.may_go { " may-go" } else { "" });
        let told = !self.about.is_empty();
        let label = boxed("tv-pace__label")
            .maybe(self.glyph.map(icon))
            .child(text("", self.label.as_str()))
            .maybe((!self.scope.is_empty()).then(|| text("tv-pace__scope", format!(" · {}", self.scope))))
            .maybe((told && !self.values.is_empty()).then(|| icon("info")));
        let chart = self.main.then(|| self.chart());
        let tip = told.then(|| {
            boxed("tv-pace__tip").attr("role", "tooltip").child(Gauge::strong("", &self.about)).all(self.rows.iter().map(|(name, value)| boxed("tv-pace__row").child(text("", name.clone())).child(text("", value.clone()))))
        });
        boxed(class)
            .attr("tabindex", "0")
            .child(label)
            .child(boxed("tv-pace__value").child(text("tv-pace__number", self.value.as_str())).maybe((!self.unit.is_empty()).then(|| text("tv-pace__unit", self.unit.as_str()))))
            .maybe((!self.under.is_empty()).then(|| Gauge::strong("tv-pace__under", &self.under)))
            .maybe(chart)
            .maybe(tip)
    }
}

/// A screen with the bar over it.
pub fn over<M: 'static>(bar: Node<M>, screen: Node<M>) -> Node<M> {
    boxed("tv-paced").child(bar).child(screen)
}

/// The bar itself; `does` stands in the last cell.
pub fn bar<M: 'static>(gauges: impl IntoIterator<Item = Gauge>, does: Node<M>) -> Node<M> {
    boxed("tv-paces").all(gauges.into_iter().map(Gauge::node)).child(boxed("tv-paces__does").child(does))
}
