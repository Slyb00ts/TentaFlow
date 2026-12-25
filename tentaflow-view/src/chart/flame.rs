// =============================================================================
// File: tentaflow-view/src/chart/flame.rs
// Purpose: Which functions take the time. Every box is a function, as wide as
//          its share of the whole; what it called hangs under it. Pressing one
//          makes it the whole. Two measurements can be laid over each other:
//          the width is the later one, the colour says what grew or shrank.
// =============================================================================

use std::collections::HashMap;

use crate::data::{Field, Tone, Value};
use crate::locale::Locale;
use crate::node::{boxed, text, Kind, Node, On, Phase, Place, Str};
use crate::parts::{self, Button, Weight};
use crate::run::{Control, Cx};

const ROW: f64 = 22.0;
const LETTER: f64 = 6.4;
/// Thinner than this says nothing and there may be thousands of them.
const LEAST: f64 = 2.0;
/// A change of less than this share of its own time is not a change.
const SAME: f64 = 0.05;
const STAY_MS: u32 = 2600;

/// One function on a stack.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Frame {
    pub name: Str,
    /// Where it comes from: a program, a library, the kernel.
    pub from: Str,
    /// Its place in the list of kinds, which gives the colour.
    pub kind: usize,
}

struct Part {
    frame: Frame,
    parent: usize,
    kids: Vec<usize>,
    depth: usize,
    /// With everything it called.
    all: f64,
    own: f64,
    before: f64,
    /// Where it begins, in the same measure as `all`.
    at: f64,
}

pub struct Flame {
    /// The first one is the whole measurement.
    boxes: Vec<Part>,
    kinds: Vec<Str>,
    measure: Field,
    /// Compared with another one, whose whole was that much.
    before: Option<f64>,
    locale: Locale,
    /// The box shown as the whole.
    whole: usize,
    says: Str,
    found: Vec<bool>,
    wide: f64,
    here: Option<usize>,
    turn: u32,
}

#[derive(Clone, Debug)]
pub enum FlameMsg {
    Size(f64),
    Over(Option<usize>),
    Touch(usize),
    Fade(u32),
    /// To the caller, to the first one called, to the one beside.
    Up,
    Down,
    Beside(i32),
    Whole(usize),
    Find(String),
    Close,
}

impl Flame {
    /// `kinds` names the colours of the boxes; `name` is the box of the whole.
    pub fn new(name: &str, kinds: &[&str], measure: Field, locale: Locale) -> Flame {
        let frame = Frame { name: name.into(), from: "".into(), kind: usize::MAX };
        let whole = Part { frame, parent: 0, kids: Vec::new(), depth: 0, all: 0.0, own: 0.0, before: 0.0, at: 0.0 };
        Flame { boxes: vec![whole], kinds: kinds.iter().map(|kind| (*kind).into()).collect(), measure, before: None, locale, whole: 0, says: "".into(), found: Vec::new(), wide: 0.0, here: None, turn: 0 }
    }

    /// Stacks from the outermost function to the one that ran, with their time.
    pub fn stacks(mut self, stacks: impl IntoIterator<Item = (Vec<Frame>, f64)>) -> Flame {
        self.lay(stacks, |one, time, last| {
            one.all += time;
            if last {
                one.own += time;
            }
        });
        self.settle();
        self
    }

    /// The same of an earlier measurement, to compare with.
    pub fn before(mut self, stacks: impl IntoIterator<Item = (Vec<Frame>, f64)>) -> Flame {
        self.lay(stacks, |one, time, _| one.before += time);
        self.before = Some(self.boxes[0].before);
        self.settle();
        self
    }

    fn lay(&mut self, stacks: impl IntoIterator<Item = (Vec<Frame>, f64)>, put: impl Fn(&mut Part, f64, bool)) {
        let mut places: HashMap<(usize, Frame), usize> = self.boxes.iter().enumerate().skip(1).map(|(at, one)| ((one.parent, one.frame.clone()), at)).collect();
        for (stack, time) in stacks {
            put(&mut self.boxes[0], time, stack.is_empty());
            let mut parent = 0;
            let last = stack.len();
            for (nth, frame) in stack.into_iter().enumerate() {
                let at = *places.entry((parent, frame)).or_insert_with_key(|(_, frame)| {
                    let depth = self.boxes[parent].depth + 1;
                    self.boxes.push(Part { frame: frame.clone(), parent, kids: Vec::new(), depth, all: 0.0, own: 0.0, before: 0.0, at: 0.0 });
                    self.boxes.len() - 1
                });
                put(&mut self.boxes[at], time, nth + 1 == last);
                parent = at;
            }
        }
    }

    /// Children go from the widest to the thinnest, a parent before its children.
    fn settle(&mut self) {
        let mut kids: Vec<Vec<usize>> = vec![Vec::new(); self.boxes.len()];
        for (at, one) in self.boxes.iter().enumerate().skip(1) {
            kids[one.parent].push(at);
        }
        for (at, mut own) in kids.into_iter().enumerate() {
            own.sort_by(|a, b| self.boxes[*b].all.total_cmp(&self.boxes[*a].all));
            let mut from = self.boxes[at].at;
            for kid in &own {
                self.boxes[*kid].at = from;
                from += self.boxes[*kid].all;
            }
            self.boxes[at].kids = own;
        }
        self.found = vec![false; self.boxes.len()];
    }

    fn share(&self, of: f64) -> f64 {
        100.0 * of / self.boxes[0].all.max(f64::MIN_POSITIVE)
    }

    fn percent(&self, value: f64) -> String {
        self.locale.with("flame.percent", &[&self.locale.number(value, if value < 10.0 { 1 } else { 0 })])
    }

    /// How much its share of the whole changed, in points.
    fn change(&self, one: &Part) -> Option<f64> {
        let whole = self.before?;
        Some(self.share(one.all) - 100.0 * one.before / whole.max(f64::MIN_POSITIVE))
    }

    fn is_above(&self, at: usize, under: usize) -> bool {
        let mut up = under;
        while up != 0 {
            up = self.boxes[up].parent;
            if up == at {
                return true;
            }
        }
        false
    }

    /// The boxes that can be seen: the way to the whole one, itself and what is
    /// under it, with their places in pixels.
    fn seen(&self) -> Vec<(usize, f64, f64)> {
        let whole = &self.boxes[self.whole];
        let mut seen = Vec::new();
        let mut up = self.whole;
        while up != 0 {
            up = self.boxes[up].parent;
            seen.push((up, 0.0, self.wide));
        }
        seen.reverse();
        let unit = self.wide / whole.all.max(f64::MIN_POSITIVE);
        let mut next = vec![self.whole];
        while let Some(at) = next.pop() {
            let one = &self.boxes[at];
            let wide = one.all * unit;
            if wide >= LEAST {
                seen.push((at, (one.at - whole.at) * unit, wide));
                next.extend(one.kids.iter().rev());
            }
        }
        seen
    }

    fn tone(&self, one: &Part) -> Tone {
        let Some(change) = self.change(one) else {
            return if one.frame.kind < self.kinds.len() { Tone::Data(one.frame.kind as u8 + 1) } else { Tone::Plain };
        };
        let mine = self.share(one.all).max(self.share(one.all) - change);
        if change.abs() <= mine * SAME {
            Tone::Plain
        } else if change > 0.0 {
            Tone::Bad
        } else {
            Tone::Good
        }
    }

    fn card(&self, at: usize, x: f64, wide: f64) -> Node<FlameMsg> {
        let one = &self.boxes[at];
        let row = |name: &'static str, value: String| boxed("tv-read__row is-plain").child(text("tv-read__name", self.locale.t(name))).child(text("tv-read__value", value));
        let time = |of: f64| format!("{} · {}", self.percent(self.share(of)), self.locale.show(&self.measure, &Value::Number(of)));
        let end = x + wide;
        let left = x + wide.min(self.wide) / 2.0 > self.wide / 2.0;
        boxed(if left { "tv-flame__card is-left" } else { "tv-flame__card" })
            .key("card")
            .attr("aria-hidden", "true")
            .place(Place::X(if left { end.min(self.wide).round() } else { x.max(0.0).round() }))
            .place(Place::Y((one.depth + 1) as f64 * ROW + 4.0))
            .child(
                boxed("tv-read")
                    .child(text("tv-read__value tv-flame__name", one.frame.name.clone()))
                    .maybe((!one.frame.from.is_empty()).then(|| text("tv-read__title", one.frame.from.clone())))
                    .child(row("flame.all", time(one.all)))
                    .maybe((one.own > 0.0 && one.own < one.all).then(|| row("flame.own", time(one.own))))
                    .maybe(self.change(one).map(|change| row("flame.change", self.locale.with("flame.points", &[&format!("{}{}", if change > 0.0 { "+" } else { "" }, self.locale.number(change, 1))])))),
            )
    }

    fn field(&self) -> Node<FlameMsg> {
        let seen = if self.wide > 0.0 { self.seen() } else { Vec::new() };
        let rows = seen.iter().map(|(at, ..)| self.boxes[*at].depth + 1).max().unwrap_or(1);
        let looking = !self.says.is_empty();
        let boxes = seen.iter().map(|&(at, x, wide)| {
            let one = &self.boxes[at];
            let fits = (wide - 10.0) / LETTER;
            let mut class = String::from("tv-flame__box");
            for (is, name) in [(self.here == Some(at), " is-here"), (at != self.whole && self.is_above(at, self.whole), " is-above"), (looking && !self.found[at], " is-hushed")] {
                if is {
                    class.push_str(name);
                }
            }
            Node::new(Kind::Button, class)
                .key(at as u64)
                .attr("tabindex", "-1")
                .attr("data-tone", self.tone(one).name())
                .attr("aria-label", format!("{}, {}", one.frame.name, self.percent(self.share(one.all))))
                .place(Place::X(x))
                .place(Place::Y(one.depth as f64 * ROW))
                .place(Place::W((wide - 1.0).max(1.0)))
                .maybe((fits >= 3.0).then(|| text("tv-flame__says", one.frame.name.clone())))
                .on(On::Hover, move |event| Some(FlameMsg::Over((event.phase == Phase::Start).then_some(at))))
                .on(On::Move, move |event| (event.touch && event.phase == Phase::Move).then_some(FlameMsg::Touch(at)))
                .sends(On::Press, FlameMsg::Whole(at))
        });
        let card = self.here.and_then(|at| seen.iter().find(|(one, ..)| *one == at)).map(|&(at, x, wide)| self.card(at, x, wide));
        boxed("tv-flame__field")
            .key("field")
            .attr("role", "group")
            .attr("tabindex", "0")
            .attr("aria-label", self.boxes[0].frame.name.clone())
            .place(Place::H(rows as f64 * ROW))
            .child(boxed("tv-flame__boxes").all(boxes))
            .maybe(card)
            .on(On::Resize, |event| Some(FlameMsg::Size(event.width)))
            .sends(On::Blur, FlameMsg::Close)
            .on(On::Key, {
                let here = self.here;
                move |event| {
                    Some(match event.text.as_str() {
                        "ArrowUp" => FlameMsg::Up,
                        "ArrowDown" => FlameMsg::Down,
                        "ArrowLeft" => FlameMsg::Beside(-1),
                        "ArrowRight" => FlameMsg::Beside(1),
                        "Enter" => FlameMsg::Whole(here?),
                        "Escape" => FlameMsg::Close,
                        _ => return None,
                    })
                }
            })
    }

    /// Time of what was found, each only once: not a function and the same one
    /// under it.
    fn sum_found(&self) -> f64 {
        let mut sum = 0.0;
        let mut next = vec![0];
        while let Some(at) = next.pop() {
            if self.found[at] {
                sum += self.boxes[at].all;
            } else {
                next.extend(&self.boxes[at].kids);
            }
        }
        sum
    }

    fn go(&mut self, to: Option<usize>, cx: &mut Cx<FlameMsg>) {
        cx.draw = to.is_some();
        if to.is_some() {
            self.here = to;
        }
    }
}

impl Control for Flame {
    type Msg = FlameMsg;

    fn view(&self) -> Node<FlameMsg> {
        let t = |key| Str::from(self.locale.t(key));
        let find = parts::Field::new(t("flame.find"), self.says.clone()).hint(t("flame.find")).icon("search").node(Some("find"), |says| FlameMsg::Find(says.to_owned()), (!self.says.is_empty()).then(|| FlameMsg::Find(String::new())));
        let key: Vec<(Tone, Str)> = match self.before {
            Some(_) => vec![(Tone::Bad, t("flame.more")), (Tone::Good, t("flame.less")), (Tone::Plain, t("flame.same"))],
            None => self.kinds.iter().enumerate().map(|(nth, name)| (Tone::Data(nth as u8 + 1), name.clone())).collect(),
        };
        let key = key.into_iter().map(|(tone, name)| boxed("tv-flame__kind").child(boxed("tv-square").attr("data-tone", tone.name())).child(text("", name)));
        let found = (!self.says.is_empty()).then(|| text("tv-flame__found", self.locale.with("flame.found", &[&self.percent(self.share(self.sum_found()))])).attr("role", "status"));
        let back = (self.whole != 0).then(|| Button::new(self.locale.t("flame.whole")).icon("fit").weight(Weight::Quiet).small().sends(FlameMsg::Whole(0)));
        let aloud = self.here.map_or_else(String::new, |at| format!("{}: {}", self.boxes[at].frame.name, self.percent(self.share(self.boxes[at].all))));
        boxed("tv-flame")
            .child(boxed("tv-flame__top").child(boxed("tv-flame__find").child(find)).maybe(found).child(boxed("tv-flame__key").all(key)).maybe(back))
            .child(self.field())
            .child(text("tv-aloud", aloud).attr("role", "status"))
    }

    fn update(&mut self, message: FlameMsg, cx: &mut Cx<FlameMsg>) {
        match message {
            FlameMsg::Size(wide) => {
                cx.draw = wide != self.wide;
                self.wide = wide;
            }
            FlameMsg::Over(here) => {
                cx.draw = here != self.here;
                self.here = here;
            }
            FlameMsg::Touch(at) => {
                self.here = Some(at);
                self.turn += 1;
                cx.after(STAY_MS, FlameMsg::Fade(self.turn));
            }
            FlameMsg::Fade(turn) if turn != self.turn => cx.draw = false,
            FlameMsg::Fade(_) => self.here = None,
            // What is shown closes first, then the look goes back to the whole.
            FlameMsg::Close if self.here.is_some() => self.here = None,
            FlameMsg::Close => self.whole = 0,
            FlameMsg::Up => {
                let to = self.here.map_or(self.whole, |at| self.boxes[at].parent);
                self.go(Some(to), cx);
            }
            FlameMsg::Down => {
                let to = self.here.map_or(Some(self.whole), |at| self.boxes[at].kids.first().copied());
                self.go(to, cx);
            }
            FlameMsg::Beside(by) => {
                let to = self.here.and_then(|at| {
                    let kids = &self.boxes[self.boxes[at].parent].kids;
                    let nth = kids.iter().position(|kid| *kid == at)?;
                    kids.get(nth.checked_add_signed(by as isize)?).copied()
                });
                self.go(to, cx);
            }
            FlameMsg::Whole(at) => {
                self.whole = if at == self.whole { self.boxes[at].parent } else { at };
                self.here = None;
            }
            FlameMsg::Find(says) => {
                let wanted = says.trim().to_lowercase();
                self.found = self.boxes.iter().map(|one| !wanted.is_empty() && one.frame.name.to_lowercase().contains(&wanted)).collect();
                self.says = says.into();
            }
        }
    }
}
