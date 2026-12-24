// =============================================================================
// File: tentaflow-view/src/call/view.rs
// Purpose: How a conversation by voice is drawn.
// =============================================================================

use super::{words, Call, CallMsg, Mic, Now, Said, SEEN};
use crate::agents::Mood;
use crate::node::{boxed, icon, text, Kind, Node, On, Phase, Place, Str};
use crate::parts::{self, Button, Weight};
use crate::scene::Shown;

/// The words beside the face (`call.css` says the same).
const ASIDE: f64 = 320.0;
/// The state above it, and the wave with the buttons under it.
const TOP: f64 = 56.0;
const LOW: f64 = 142.0;
/// How much larger than its stage the face is, on every side: up, right, down,
/// left. Its eyes stand in the upper third, and the chin goes behind the buttons.
const OVER: [f64; 4] = [0.30, 0.16, 0.04, 0.16];
const OVER_NARROW: [f64; 4] = [0.08, 0.04, -0.06, 0.04];

fn name(mood: Mood) -> &'static str {
    match mood {
        Mood::Idle => "idle",
        Mood::Listens => "listens",
        Mood::Thinks => "thinks",
        Mood::Speaks => "speaks",
    }
}

impl Call {
    fn t(&self, key: &'static str) -> &'static str {
        self.locale.t(key)
    }

    /// Tells the face where nothing stands before it.
    pub(super) fn stand(&self) {
        if self.high <= 0.0 {
            return;
        }
        let [up, right, down, left] = if self.is_narrow() { OVER_NARROW } else { OVER };
        let high = 1.0 + up + down;
        let part = |own: f64| (own / self.high + up) / high;
        self.face.stands_in(1.0 / (1.0 + left + right), part(TOP), part((self.high - LOW).max(TOP + 1.0)));
    }

    pub(super) fn draw(&self) -> Node<CallMsg> {
        let narrow = self.is_narrow();
        let mut class = String::from("tv-call");
        if narrow {
            class.push_str(" is-narrow");
        }
        if self.open {
            class.push_str(" is-open");
        }
        boxed(class)
            .attr("role", "group")
            .attr("aria-label", self.t("call"))
            .attr("data-mood", name(self.seen()))
            .on(On::Resize, |event| Some(CallMsg::Wide(event.width, event.height)))
            .child(self.stage())
            .child(self.aside())
    }

    fn stage(&self) -> Node<CallMsg> {
        let size = if self.is_narrow() { self.wide } else { self.wide - ASIDE };
        let [up, right, down, left] = if self.is_narrow() { OVER_NARROW } else { OVER };
        let part = |own: f64| format!("{:.0}%", -own * 100.0);
        let face = Node::new(Kind::Scene, "tv-call__face")
            .key("face")
            .attr("aria-hidden", "true")
            .place(Place::Var("--over", format!("{} {} {} {}", part(up), part(right), part(down), part(left))))
            .place(Place::Scene(Shown(self.face.clone())));
        let says: Str = self.says.clone().unwrap_or_else(|| {
            self.t(match self.mood {
                _ if self.mic == Mic::Off => "call.off",
                Mood::Idle => "call.idle",
                Mood::Listens if self.mic == Mic::Muted => "call.muted",
                Mood::Listens => "call.listens",
                Mood::Thinks => "call.thinks",
                Mood::Speaks => "call.speaks",
            })
            .into()
        });
        let state = boxed("tv-call__top").child(boxed("tv-call__state").attr("role", "status").child(boxed("tv-call__dot")).child(text("", says)));
        let wave = Node::new(Kind::Scene, "tv-call__wave").key("wave").attr("aria-hidden", "true").place(Place::Scene(Shown(self.wave.clone())));
        boxed("tv-call__stage")
            // It looks at the pointer, wherever it is over the stage.
            .on(On::Move, move |event| {
                let at = (event.phase == Phase::Move && size > 0.0 && event.height > 0.0).then(|| ((event.in_x / event.width - 0.5) * 2.0, (event.in_y / event.height - 0.5) * 2.0));
                Some(CallMsg::Look(at))
            })
            .child(face)
            .child(boxed("tv-call__shade").attr("aria-hidden", "true"))
            .child(state)
            .child(boxed("tv-call__low").maybe(if self.is_narrow() { self.caption() } else { None }).child(wave).child(self.dock()))
    }

    /// Where there is no place for all the words: the ones that are spoken now, or
    /// what was understood while the answer is made.
    fn caption(&self) -> Option<Node<CallMsg>> {
        let node = boxed("tv-call__caption").key("caption").attr("aria-hidden", "true").leaves(200);
        if let Some(now) = &self.now {
            let own = self.said.iter().find(|own| own.id == now.id)?;
            let all = words(&own.says);
            let from = now.from.min(all.len());
            return Some(node.all(all[from..now.to.clamp(from, all.len())].iter().enumerate().map(|(nth, own)| word(now, from + nth, own))));
        }
        let own = self.said.iter().rev().find(|own| own.mine).filter(|own| self.mood == Mood::Thinks && !own.waits && !own.says.is_empty())?;
        Some(node.child(text("tv-call__asked", own.says.clone())))
    }

    fn dock(&self) -> Node<CallMsg> {
        let button = |class: &'static str, glyph: &'static str, says: &'static str, off: bool, message: CallMsg| {
            Node::new(Kind::Button, class).attr("aria-label", self.t(says)).attr("title", self.t(says)).attr_if(off, "disabled", "").child(icon(glyph)).sends(On::Press, message)
        };
        let begun = self.mic != Mic::Off;
        let answers = matches!(self.mood, Mood::Thinks | Mood::Speaks) || self.now.is_some();
        let mic = match self.mic {
            Mic::Off => button("tv-call__button is-main", "mic", "call.begin", false, CallMsg::Mic),
            Mic::On => button("tv-call__button is-main", "mic", "call.mute", false, CallMsg::Mic).attr("aria-pressed", "true"),
            Mic::Muted => button("tv-call__button is-main is-off", "mic-off", "call.unmute", false, CallMsg::Mic).attr("aria-pressed", "false"),
        };
        let loud = if self.loud { button("tv-call__button", "volume", "call.quiet", !begun, CallMsg::Loud) } else { button("tv-call__button is-off", "volume-off", "call.loud", !begun, CallMsg::Loud) };
        boxed("tv-call__dock")
            .attr("role", "toolbar")
            .attr("aria-label", self.t("call"))
            .maybe(self.is_narrow().then(|| button(if self.open { "tv-call__button is-on" } else { "tv-call__button" }, "message", "call.words", false, CallMsg::Words).attr("aria-expanded", if self.open { "true" } else { "false" }).key("words")))
            .child(loud.key("loud"))
            .child(mic.key("mic"))
            .child(button("tv-call__button", "stop", "call.stop", !answers, CallMsg::Stop).key("stop"))
            .child(button("tv-call__button is-end", "x", "call.end", false, CallMsg::End).key("end"))
    }

    fn aside(&self) -> Node<CallMsg> {
        let from = self.said.len().saturating_sub(SEEN);
        let last = self.said.iter().rposition(|own| !own.mine);
        let mut all: Vec<Node<CallMsg>> = self.said[from..].iter().enumerate().map(|(nth, own)| self.said(own, last == Some(from + nth))).collect();
        // While they still speak there is nothing to read yet.
        if self.hears && !self.said.last().is_some_and(|own| own.mine && own.waits) {
            all.push(self.item(true, None, true, "now".into()).child(text("tv-call__note", self.t("call.hears"))));
        }
        let list = if all.is_empty() { boxed("tv-call__none").child(icon("message")).child(text("", self.t("call.none"))) } else { boxed("tv-call__list").all(all) };
        boxed("tv-call__aside")
            .attr("role", "complementary")
            .attr("aria-label", self.t("call.said"))
            .attr_if(self.is_narrow() && !self.open, "inert", "")
            .child(
                boxed("tv-call__head")
                    .child(text("tv-call__title", self.t("call.said")))
                    .maybe((self.mic != Mic::Off).then(|| parts::state(crate::data::Tone::Good, self.t("call.live").into())))
                    .maybe(self.is_narrow().then(|| Button::new(self.t("toast.close")).icon("x").bare().small().weight(Weight::Quiet).sends(CallMsg::Words))),
            )
            .child(boxed("tv-call__all").key("all").attr("follows", "end").attr("role", "log").attr("tabindex", "0").attr("aria-label", self.t("call.said")).child(boxed("tv-call__frame").child(list)))
    }

    fn item(&self, mine: bool, at: Option<i64>, now: bool, key: Str) -> Node<CallMsg> {
        let mut class = String::from(if mine { "tv-call__one is-mine" } else { "tv-call__one" });
        if now {
            class.push_str(" is-now");
        }
        let who: Str = if mine { self.t("call.you").into() } else { self.who.clone() };
        boxed(class).key(key).child(boxed("tv-call__who").child(text("", who)).maybe(at.map(|at| text("tv-call__at", self.locale.day_and_clock(at).1))))
    }

    fn said(&self, own: &Said, last: bool) -> Node<CallMsg> {
        let speaks = self.now.as_ref().filter(|now| now.id == own.id);
        let item = self.item(own.mine, own.at, own.waits || speaks.is_some(), own.id.clone());
        if own.says.is_empty() {
            let note = text("tv-call__note", self.t(if own.mine { "call.recognizes" } else { "call.prepares" }));
            return if own.waits { item.child(boxed("tv-call__waits").child(boxed("tv-call__dots").attr("aria-hidden", "true").all((0..3).map(|_| boxed("")))).child(note)) } else { item };
        }
        let says = match speaks {
            Some(now) => boxed("tv-call__says is-spoken").all(words(&own.says).iter().enumerate().map(|(nth, own)| word(now, nth, own))),
            None if own.mine => text("tv-call__says", own.says.clone()),
            None => text(if last { "tv-call__says is-last" } else { "tv-call__says" }, words(&own.says).join(" ")),
        };
        item.child(says)
    }
}

fn word(now: &Now, nth: usize, says: &str) -> Node<CallMsg> {
    let class = match nth.cmp(&now.word) {
        std::cmp::Ordering::Less => "tv-call__word is-said",
        std::cmp::Ordering::Equal => "tv-call__word is-said is-heard",
        std::cmp::Ordering::Greater if nth < now.to => "tv-call__word is-soon",
        std::cmp::Ordering::Greater => "tv-call__word",
    };
    // The space belongs to the word, so a line may break after it.
    text(class, format!("{says} "))
}
