// =============================================================================
// File: tentaflow-view/src/chart/shares.rs
// Purpose: Parts of one whole: a ring, and beside it the list that says which
//          part is which and how much it is. For a few parts; many parts are
//          bars.
// =============================================================================

use crate::data::{Field, Tone, Value};
use crate::locale::Locale;
use crate::node::{boxed, text, Kind, Node, On, Phase, Place, Str};
use crate::run::{Control, Cx};

use super::outline;

const MOST: usize = 5;
const SIZE: f64 = 148.0;
const RADIUS: f64 = 63.0;
/// Space between two parts, in pixels along the ring.
const GAP: f64 = 3.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub id: Str,
    pub name: Str,
    pub tone: Tone,
    pub value: f64,
}

pub struct Shares {
    measure: Field,
    parts: Vec<Part>,
    /// Pressing a part tells the owner.
    opens: bool,
    here: Option<usize>,
    locale: Locale,
}

#[derive(Clone, Debug)]
pub enum SharesMsg {
    Here(Option<usize>),
    Open(usize),
    Put(Vec<(Str, Str, f64)>),
}

/// Whole percents that add up to a hundred: the ones that lost most by rounding
/// get what is left.
pub fn percents(values: &[f64]) -> Vec<u32> {
    let sum: f64 = values.iter().sum();
    if sum <= 0.0 {
        return vec![0; values.len()];
    }
    let exact: Vec<f64> = values.iter().map(|value| value / sum * 100.0).collect();
    let mut whole: Vec<u32> = exact.iter().map(|share| share.floor() as u32).collect();
    let mut order: Vec<usize> = (0..values.len()).collect();
    order.sort_by(|a, b| exact[*b].fract().total_cmp(&exact[*a].fract()));
    let left = 100u32.saturating_sub(whole.iter().sum()) as usize;
    order.into_iter().take(left).for_each(|at| whole[at] += 1);
    whole
}

impl Shares {
    pub fn new(measure: Field, parts: Vec<(Str, Str, f64)>, locale: Locale) -> Shares {
        let mut shares = Shares { measure, parts: Vec::new(), opens: false, here: None, locale };
        shares.put(parts);
        shares
    }

    pub fn opens(mut self) -> Shares {
        self.opens = true;
        self
    }

    fn put(&mut self, parts: Vec<(Str, Str, f64)>) {
        // A part keeps its colour when another one has nothing.
        let few = parts.len() <= MOST;
        let mut parts: Vec<_> = parts.into_iter().zip(1u8..).filter(|((_, _, value), _)| *value > 0.0).collect();
        if parts.len() > MOST {
            let rest = parts.split_off(MOST - 1).into_iter().map(|((_, _, value), _)| value).sum();
            parts.push((("rest".into(), self.locale.t("chart.rest").into(), rest), 0));
        }
        self.parts = parts
            .into_iter()
            .zip(1u8..)
            .map(|(((id, name, value), own), nth)| Part { tone: if &*id == "rest" { Tone::Plain } else { Tone::Data(if few { own } else { nth }) }, id, name, value })
            .collect();
        self.here = None;
    }

    /// Inside the ring there is no room for the noun; the list has it.
    fn bare(&self, value: f64) -> Str {
        self.locale.bare(&self.measure, &Value::Number(value))
    }

    fn says(&self, value: f64) -> Str {
        self.locale.show(&self.measure, &Value::Number(value))
    }
}

impl Control for Shares {
    type Msg = SharesMsg;

    fn view(&self) -> Node<SharesMsg> {
        let sum: f64 = self.parts.iter().map(|part| part.value).sum();
        let percents = percents(&self.parts.iter().map(|part| part.value).collect::<Vec<_>>());
        let gap = if self.parts.len() > 1 { GAP / (std::f64::consts::TAU * RADIUS) } else { 0.0 };
        let mut from = 0.0;
        let over = |at: usize| move |event: &crate::Event| Some(SharesMsg::Here((event.phase == Phase::Start).then_some(at)));
        let hushed = |class: &str, at: usize| if self.here.is_some_and(|here| here != at) { format!("{class} is-hushed") } else { class.to_owned() };
        let arcs: Vec<_> = self
            .parts
            .iter()
            .enumerate()
            .map(|(at, part)| {
                let share = part.value / sum;
                // A part too small to be seen is still there.
                let (begins, ends) = (from + gap / 2.0, (from + share - gap / 2.0).max(from + gap / 2.0 + 0.002));
                from += share;
                let path = outline::arc((SIZE / 2.0, SIZE / 2.0), RADIUS, begins, ends);
                Node::new(Kind::Path, hushed("tv-ring__part", at)).key(part.id.clone()).attr("data-tone", part.tone.name()).attr("pathLength", "1").place(Place::Shape { path, seen: true }).on(On::Hover, over(at))
            })
            .collect();
        let (value, name) = match self.here.and_then(|here| self.parts.get(here)) {
            Some(part) => (self.bare(part.value), part.name.clone()),
            None => (self.bare(sum), self.locale.t("chart.total").into()),
        };
        let ring = boxed("tv-ring").attr("aria-hidden", "true").place(Place::W(SIZE)).place(Place::H(SIZE)).child(Node::new(Kind::Drawing, "tv-draw").all(arcs)).child(
            boxed("tv-ring__in").child(text("tv-ring__value", value)).child(text("tv-ring__name", name)),
        );
        let rows = self.parts.iter().enumerate().map(|(at, part)| {
            let row = Node::new(if self.opens { Kind::Button } else { Kind::Box }, hushed("tv-share", at))
                .key(part.id.clone())
                .attr("data-tone", part.tone.name())
                .attr_if(!self.opens, "role", "listitem")
                .child(boxed("tv-square"))
                .child(text("tv-share__name", part.name.clone()))
                .child(text("tv-share__value", self.says(part.value)))
                .child(text("tv-share__part", format!("{}%", percents[at])))
                .on(On::Hover, over(at));
            if self.opens { row.on(On::Press, move |_| Some(SharesMsg::Open(at))) } else { row }
        });
        boxed("tv-shares").child(ring).child(boxed("tv-shares__list").attr_if(!self.opens, "role", "list").attr("aria-label", self.measure.label.clone()).all(rows))
    }

    fn update(&mut self, message: SharesMsg, cx: &mut Cx<SharesMsg>) {
        match message {
            SharesMsg::Here(here) => {
                cx.draw = here != self.here;
                self.here = here;
            }
            SharesMsg::Open(at) => {
                cx.draw = false;
                if let Some(part) = self.parts.get(at) {
                    cx.emit("open", vec![("id".into(), Value::Text(part.id.clone()))]);
                }
            }
            SharesMsg::Put(parts) => self.put(parts),
        }
    }
}
