// =============================================================================
// File: tentaflow-view/src/chart/heat.rs
// Purpose: A field of squares, each as strong as its number: hours of the days
//          of a week, wards and months. One colour from weak to strong.
// =============================================================================

use crate::data::{Field, Value};
use crate::locale::Locale;
use crate::node::{boxed, text, Node, On, Phase, Place, Str};
use crate::run::{Control, Cx};

/// Strengths a person can still tell apart, without the one for nothing.
const STEPS: usize = 5;
const STAY_MS: u32 = 2600;

pub struct Heat {
    rows: Vec<Str>,
    columns: Vec<Str>,
    measure: Field,
    /// Row after row.
    values: Vec<Vec<Option<f64>>>,
    locale: Locale,
    wide: f64,
    here: Option<(usize, usize)>,
    aloud: bool,
    turn: u32,
}

#[derive(Clone, Debug)]
pub enum HeatMsg {
    Size(f64),
    At { x: f64, y: f64, touch: bool },
    Leave { touch: bool },
    Fade(u32),
    Step(i32, i32),
    Close,
}

impl Heat {
    pub fn new(rows: Vec<Str>, columns: Vec<Str>, measure: Field, values: Vec<Vec<Option<f64>>>, locale: Locale) -> Heat {
        Heat { rows, columns, measure, values, locale, wide: 0.0, here: None, aloud: false, turn: 0 }
    }

    fn value(&self, row: usize, column: usize) -> Option<f64> {
        self.values.get(row)?.get(column).copied().flatten()
    }

    fn says(&self, row: usize, column: usize) -> Str {
        self.value(row, column).map_or_else(|| self.locale.t("chart.none").into(), |value| self.locale.show(&self.measure, &Value::Number(value)))
    }

    fn name(&self, row: usize, column: usize) -> String {
        format!("{}, {}", self.rows[row], self.columns[column])
    }

    fn leave(&mut self) {
        self.here = None;
        self.aloud = false;
    }
}

impl Control for Heat {
    type Msg = HeatMsg;

    fn view(&self) -> Node<HeatMsg> {
        let most = self.values.iter().flatten().flatten().copied().fold(0.0, f64::max);
        let step = |value: Option<f64>| match value {
            None => "none".to_owned(),
            Some(value) if value <= 0.0 || most <= 0.0 => "0".to_owned(),
            Some(value) => ((value / most * STEPS as f64).ceil() as usize).clamp(1, STEPS).to_string(),
        };
        let (rows, columns) = (self.rows.len(), self.columns.len());
        let cells = (0..rows).flat_map(|row| {
            (0..columns).map(move |column| (row, column)).map(|(row, column)| {
                boxed(if self.here == Some((row, column)) { "tv-heat__cell is-here" } else { "tv-heat__cell" }).attr("data-step", step(self.value(row, column)))
            })
        });
        let longest = self.columns.iter().map(|name| name.chars().count()).max().unwrap_or(0) as f64 * 6.4 + 6.0;
        let every = if self.wide > 0.0 { (longest * columns as f64 / self.wide).ceil().max(1.0) as usize } else { columns.max(1) };
        let card = self.here.map(|(row, column)| {
            let share = |at: usize, of: usize| format!("{:.2}%", (at as f64 + 0.5) / of as f64 * 100.0);
            boxed(if column * 2 >= columns { "tv-heat__card is-left" } else { "tv-heat__card" })
                .key("card")
                .attr("aria-hidden", "true")
                .place(Place::Var("--x", share(column, columns)))
                .place(Place::Var("--y", share(row, rows)))
                .child(boxed("tv-read").child(text("tv-read__title", self.name(row, column))).child(text("tv-read__value", self.says(row, column))))
        });
        let field = boxed("tv-heat__cells")
            .key("cells")
            .attr("role", "img")
            .attr("tabindex", "0")
            .attr("aria-label", self.measure.label.clone())
            .place(Place::Var("--columns", columns.to_string()))
            .all(cells)
            .maybe(card)
            .on(On::Resize, |event| Some(HeatMsg::Size(event.width)))
            .on(On::Move, |event| {
                let at = |way: f64, long: f64| if long > 0.0 { way / long } else { 0.0 };
                Some(if event.phase == Phase::Cancel { HeatMsg::Leave { touch: event.touch } } else { HeatMsg::At { x: at(event.in_x, event.width), y: at(event.in_y, event.height), touch: event.touch } })
            })
            .sends(On::Blur, HeatMsg::Close)
            .on(On::Key, |event| {
                Some(match event.text.as_str() {
                    "ArrowLeft" => HeatMsg::Step(0, -1),
                    "ArrowRight" => HeatMsg::Step(0, 1),
                    "ArrowUp" => HeatMsg::Step(-1, 0),
                    "ArrowDown" => HeatMsg::Step(1, 0),
                    "Escape" => HeatMsg::Close,
                    _ => return None,
                })
            });
        let aloud = self.here.filter(|_| self.aloud).map_or_else(String::new, |(row, column)| format!("{}: {}", self.name(row, column), self.says(row, column)));
        boxed("tv-heat")
            .child(
                boxed("tv-heat__key")
                    .attr("aria-hidden", "true")
                    .child(text("tv-legend__what", self.measure.label.clone()))
                    .child(text("", self.locale.t("chart.less")))
                    .all((0..=STEPS).map(|step| boxed("tv-heat__cell").attr("data-step", step.to_string())))
                    .child(text("", self.locale.t("chart.more"))),
            )
            .child(boxed("tv-heat__rows").attr("aria-hidden", "true").all(self.rows.iter().map(|name| text("", name.clone()))))
            .child(field)
            .child(
                boxed("tv-heat__columns")
                    .attr("aria-hidden", "true")
                    .place(Place::Var("--columns", columns.to_string()))
                    .all(self.columns.iter().enumerate().map(|(at, name)| text("", if at % every == 0 { name.clone() } else { "".into() }))),
            )
            .child(text("tv-aloud", aloud).attr("role", "status"))
    }

    fn update(&mut self, message: HeatMsg, cx: &mut Cx<HeatMsg>) {
        let (rows, columns) = (self.rows.len(), self.columns.len());
        match message {
            HeatMsg::Size(wide) => {
                cx.draw = wide != self.wide;
                self.wide = wide;
            }
            HeatMsg::At { x, y, touch } => {
                let at = |share: f64, of: usize| ((share * of as f64).max(0.0) as usize).min(of.saturating_sub(1));
                let here = (rows > 0 && columns > 0).then(|| (at(y, rows), at(x, columns)));
                cx.draw = here != self.here || self.aloud;
                self.aloud = false;
                self.here = here;
                if touch {
                    self.turn += 1;
                }
            }
            HeatMsg::Leave { touch: true } => {
                self.turn += 1;
                cx.after(STAY_MS, HeatMsg::Fade(self.turn));
                cx.draw = false;
            }
            HeatMsg::Fade(turn) if turn != self.turn => cx.draw = false,
            HeatMsg::Leave { touch: false } | HeatMsg::Close | HeatMsg::Fade(_) => {
                cx.draw = self.here.is_some();
                self.leave();
            }
            HeatMsg::Step(down, right) => {
                let go = |at: usize, by: i32, of: usize| at.saturating_add_signed(by as isize).min(of.saturating_sub(1));
                self.here = Some(self.here.map_or((0, 0), |(row, column)| (go(row, down, rows), go(column, right, columns)))).filter(|_| rows > 0 && columns > 0);
                self.aloud = true;
            }
        }
    }
}
