// =============================================================================
// File: tentaflow-view/src/busy.rs
// Purpose: A place whose data is not here yet, or will not come: grey shapes of
//          what will stand there, how far a work is, what went wrong and how to
//          try again, and the line of steps of a longer work.
// =============================================================================

use crate::data::Tone;
use crate::locale::Locale;
use crate::node::{boxed, icon, text, Kind, Node, On, Place, Str};
use crate::parts;
use crate::toasts::Say;

/// What will stand in the place, so that nothing jumps when it comes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bones {
    /// Sentences.
    Words(usize),
    Rows(usize),
    People(usize),
    Figures(usize),
    Chart,
}

/// Grey shapes; they come after a moment, so a quick answer shows none.
pub fn bones<M: 'static>(locale: &Locale, shape: Bones) -> Node<M> {
    let line = |share: u32| boxed("tv-bone").place(Place::Var("--share", format!("{share}%")));
    // The same lengths every time: random ones would jump when drawn again.
    let long = |at: usize, of: usize| 46 + ((at * 37 + of * 23) % 45) as u32;
    let (class, inside): (_, Vec<Node<M>>) = match shape {
        Bones::Words(many) => ("tv-bones is-words", (0..many).map(|at| line(if at + 1 == many { 62 } else { 100 - (at as u32 * 5) % 12 })).collect()),
        Bones::Rows(many) => ("tv-bones is-rows", (0..many).map(|at| boxed("tv-bones__row").all((0..4).map(|of| boxed("").child(line(long(at, of)))))).collect()),
        Bones::People(many) => (
            "tv-bones is-people",
            (0..many).map(|at| boxed("tv-bones__one").child(boxed("tv-bone is-round")).child(boxed("tv-bones__lines").child(line(long(at, 1) / 2)).child(line(long(at, 2))))).collect(),
        ),
        Bones::Figures(many) => ("tv-figures", (0..many).map(|_| boxed("tv-figure").child(line(52)).child(line(38).attr("data-big", "")).child(line(64))).collect()),
        Bones::Chart => ("tv-bones is-chart", (0..12).map(|at| boxed("tv-bone").place(Place::Var("--share", format!("{}%", long(at, 3))))).collect()),
    };
    boxed("tv-waits").attr("role", "status").attr("aria-busy", "true").attr("aria-label", locale.t("busy")).child(boxed(class).attr("aria-hidden", "true").all(inside))
}

/// The person has something to do elsewhere and the program waits for it.
pub fn awaits<M: 'static>(title: impl Into<Str>, says: impl Into<Str>) -> Node<M> {
    let title = title.into();
    boxed("tv-await").attr("role", "status").child(ring(34, title.clone())).child(text("tv-await__title", title)).child(text("tv-await__says", says))
}

/// A thing that is asked for: not here yet, here, or it will not come.
#[derive(Clone, Debug, PartialEq)]
pub enum Load<T> {
    Waits,
    Here(T),
    Wrong(Str),
}

impl<T> Load<T> {
    /// One of the three in the same place, the old one goes as the new one comes.
    pub fn view<M: Clone + 'static>(&self, locale: &Locale, shape: Bones, again: M, here: impl FnOnce(&T) -> Node<M>) -> Node<M> {
        let (name, inside) = match self {
            Load::Waits => ("waits", bones(locale, shape)),
            Load::Here(value) => ("here", here(value)),
            Load::Wrong(why) => ("wrong", failed(locale, locale.t("busy.failed").into(), why.clone(), again)),
        };
        boxed("tv-held").child(boxed("tv-held__in").key(name).leaves(200).child(inside))
    }
}

/// Nothing can be shown here, why, and one button to try again.
pub fn failed<M: Clone + 'static>(locale: &Locale, title: Str, why: Str, again: M) -> Node<M> {
    parts::nothing("warning", title, why, Some(parts::Button::new(locale.t("again")).icon("refresh").sends(again))).attr("data-tone", "bad").attr("role", "alert")
}

/// The same over the lower edge of what was read before and stays.
pub fn lost<M: Clone + 'static>(locale: &Locale, why: Str, again: M) -> Node<M> {
    boxed("tv-float is-wrong")
        .key("float")
        .leaves(140)
        .attr("role", "alert")
        .attr("title", why)
        .child(icon("warning"))
        .child(text("tv-float__says", locale.t("busy.failed")))
        .child(parts::Button::new(locale.t("again")).icon("refresh").small().sends(again))
}

/// The same as news, where what is on the screen is only a moment old.
pub fn lost_says<M>(locale: &Locale, why: Str, again: M) -> Say<M> {
    Say::bad(locale.t("busy.failed")).says(why).does(locale.t("again"), again)
}

/// Turns while something works; for a place, not for a button.
pub fn ring<M: 'static>(size: u16, label: impl Into<Str>) -> Node<M> {
    boxed("tv-spin is-sized").place(Place::Var("--size", format!("{size}px"))).attr("role", "status").attr("aria-label", label)
}

/// Three dots for a place in a sentence.
pub fn dots<M: 'static>(label: impl Into<Str>) -> Node<M> {
    boxed("tv-dots").attr("role", "status").attr("aria-label", label).all((0..3).map(|_| boxed("")))
}

/// A work, how far it is and what it does now.
pub struct Doing {
    pub name: Str,
    /// 0 to 1; nothing when nobody knows how long it takes.
    pub share: Option<f64>,
    pub tone: Tone,
    /// `zostało około 2 min`
    pub says: Str,
}

impl Doing {
    pub fn new(name: impl Into<Str>, share: Option<f64>) -> Doing {
        Doing { name: name.into(), share, tone: Tone::Accent, says: "".into() }
    }

    pub fn tone(mut self, tone: Tone) -> Doing {
        self.tone = tone;
        self
    }

    pub fn says(mut self, says: impl Into<Str>) -> Doing {
        self.says = says.into();
        self
    }

    pub fn node<M: 'static>(self) -> Node<M> {
        let share = self.share.map(|share| text("tv-doing__share", format!("{:.0}%", (share.clamp(0.0, 1.0) * 100.0).floor())));
        let bar = match self.share {
            Some(share) => parts::progress(share, self.tone, self.name.clone()),
            None => boxed("tv-progress is-endless").attr("role", "progressbar").attr("aria-label", self.name.clone()).attr("data-tone", self.tone.name()).child(boxed("tv-progress__run")),
        };
        boxed("tv-doing")
            .child(boxed("tv-doing__head").child(text("tv-doing__name", self.name)).maybe((!self.says.is_empty()).then(|| text("tv-doing__says", self.says))).maybe(share))
            .child(bar)
    }
}

/// The steps of a longer work. One that is done can be opened again when `to`
/// says how; the next ones cannot.
pub fn steps<M: Clone + 'static>(locale: &Locale, labels: impl IntoIterator<Item = Str>, now: usize, to: impl Fn(usize) -> Option<M>) -> Node<M> {
    let all: Vec<Node<M>> = labels
        .into_iter()
        .enumerate()
        .map(|(at, label)| {
            let (class, sign) = match at.cmp(&now) {
                std::cmp::Ordering::Less => ("tv-step is-done", boxed("tv-step__sign").child(icon("check"))),
                std::cmp::Ordering::Equal => ("tv-step is-now", text("tv-step__sign", (at + 1).to_string())),
                std::cmp::Ordering::Greater => ("tv-step", text("tv-step__sign", (at + 1).to_string())),
            };
            let node = Node::new(Kind::Button, class).key(at as u64).attr_if(at == now, "aria-current", "step").child(sign).child(text("tv-step__label", label));
            match to(at).filter(|_| at < now) {
                Some(message) => node.sends(On::Press, message),
                None => node.attr("tabindex", "-1"),
            }
        })
        .collect();
    let says = locale.with("step", &[&(now + 1).min(all.len()).to_string(), &all.len().to_string()]);
    boxed("tv-steps").child(text("tv-steps__says", says)).all(all)
}
