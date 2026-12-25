// =============================================================================
// File: tentaflow-view/src/call/view.rs
// Purpose: How a conversation by voice is drawn.
// =============================================================================

use std::cmp::Ordering;

use super::{Call, CallMsg, Line, Mic, Now, CLOSE, SEEN};
use crate::agents::Mood;
use crate::data::Tone;
use crate::node::{boxed, icon, text, Kind, Node, On, Phase, Place, Str};
use crate::parts;
use crate::scene::Shown;

/// The words beside the face, with much room and with less (`call.css` says the
/// same).
const ASIDE: [f64; 2] = [340.0, 300.0];
/// The state above it, and the wave with the buttons under it.
const TOP: f64 = 56.0;
const LOW: f64 = 142.0;
/// How much larger than its stage the face is, on every side: up, right, down,
/// left. Its eyes stand in the upper third, and the chin goes behind the buttons.
const OVER: [f64; 4] = [0.30, 0.16, 0.04, 0.16];
const OVER_NARROW: [f64; 4] = [0.08, 0.04, -0.06, 0.04];
const BARS: usize = 34;

impl Call {
    fn t(&self, key: &'static str) -> &'static str {
        self.locale.t(key)
    }

    fn over(&self) -> [f64; 4] {
        if self.is_narrow() { OVER_NARROW } else { OVER }
    }

    /// Tells the face where nothing stands before it.
    pub(super) fn stand(&self) {
        if self.high <= 0.0 {
            return;
        }
        let [up, right, down, left] = self.over();
        let high = 1.0 + up + down;
        let part = |own: f64| (own / self.high + up) / high;
        self.face.stands_in(self.is_narrow(), 1.0 / (1.0 + left + right), part(TOP), part((self.high - LOW).max(TOP + 1.0)));
    }

    pub(super) fn draw(&self) -> Node<CallMsg> {
        let is_close = self.wide > 0.0 && self.wide < CLOSE;
        let mood = match self.seen() {
            Mood::Idle => "idle",
            Mood::Listens => "listens",
            Mood::Thinks => "thinks",
            Mood::Speaks => "speaks",
        };
        boxed(if self.is_narrow() { "tv-call is-narrow" } else if is_close { "tv-call is-close" } else { "tv-call" })
            .attr("role", "group")
            .attr("aria-label", self.t("call"))
            .attr("data-mood", mood)
            // Held while somebody speaks, where it is too loud to hear when he does.
            .attr("aria-keyshortcuts", "Space")
            .on(On::Held, |event| Some(CallMsg::Hold(event.phase == Phase::Start)))
            .on(On::Resize, |event| Some(CallMsg::Wide(event.width, event.height)))
            .child(self.stage(if self.is_narrow() { 0.0 } else { ASIDE[usize::from(is_close)] }))
            .maybe((!self.is_narrow()).then(|| self.aside()))
    }

    fn stage(&self, aside: f64) -> Node<CallMsg> {
        let size = self.wide - aside;
        let over = self.over().map(|own| format!("{:.0}%", -own * 100.0)).join(" ");
        let says = self.t(match self.mood {
            Mood::Listens if self.mic == Mic::Muted => "call.muted",
            Mood::Listens => "call.listens",
            Mood::Thinks => "call.thinks",
            Mood::Speaks => "call.speaks",
            Mood::Idle => "call.idle",
        });
        boxed("tv-call__stage")
            // It looks at the pointer, wherever it is over the stage.
            .on(On::Move, move |event| {
                let at = (event.phase == Phase::Move && size > 0.0 && event.height > 0.0).then(|| ((event.in_x / event.width - 0.5) * 2.0, (event.in_y / event.height - 0.5) * 2.0));
                Some(CallMsg::Look(at))
            })
            .child(Node::new(Kind::Scene, "tv-call__face").key("face").attr("aria-hidden", "true").place(Place::Var("--over", over)).place(Place::Scene(Shown(self.face.clone()))))
            .child(boxed("tv-call__top").child(boxed("tv-call__state").attr("role", "status").child(boxed("tv-call__dot")).child(text("", says))))
            .child(boxed("tv-call__low").child(boxed("tv-call__wave").attr("aria-hidden", "true").all((0..BARS).map(|_| boxed("")))).child(self.dock()))
    }

    fn dock(&self) -> Node<CallMsg> {
        let button = |class: &'static str, glyph: &'static str, says: &'static str, off: bool, message: CallMsg| {
            Node::new(Kind::Button, class).attr("aria-label", self.t(says)).attr("title", self.t(says)).attr_if(off, "disabled", "").child(icon(glyph)).sends(On::Press, message)
        };
        let off = self.mic == Mic::Off;
        let (main, says) = match self.mic {
            Mic::Off => ("tv-call__button is-main", "call.begin"),
            Mic::On => ("tv-call__button is-main", "call.mute"),
            Mic::Muted => ("tv-call__button is-main is-off", "call.unmute"),
        };
        boxed("tv-call__dock")
            .child(button(if self.loud { "tv-call__button" } else { "tv-call__button is-off" }, "volume", "call.loud", off, CallMsg::Loud).attr("aria-pressed", if self.loud { "true" } else { "false" }))
            .child(button(main, "mic", says, false, CallMsg::Mic))
            .child(button("tv-call__button", "pause", "call.stop", off, CallMsg::Stop))
            .child(button("tv-call__button is-end", "x", "call.end", false, CallMsg::End).attr("aria-keyshortcuts", "Escape"))
    }

    fn aside(&self) -> Node<CallMsg> {
        let from = self.said.len().saturating_sub(SEEN);
        let last = self.answer();
        let all = self.said[from..].iter().enumerate().filter_map(|(nth, own)| self.line(own, last == Some(from + nth)));
        // While they still speak there is nothing to read yet.
        let hears = self.hears && !self.said.last().is_some_and(|own| own.said.mine && own.said.waits);
        let (tone, state) = if self.mic == Mic::Off { (Tone::Plain, "call.waits") } else { (Tone::Good, "call.live") };
        let list = boxed("tv-call__list").all(all).maybe(hears.then(|| self.item(true, true, None).key("now").child(text("tv-call__note", self.t("call.hears")))));
        boxed("tv-call__aside")
            .attr("role", "complementary")
            .attr("aria-label", self.t("call.said"))
            .child(boxed("tv-call__head").child(icon("message")).child(text("tv-call__title", self.t("call.said"))).child(parts::state(tone, self.t(state).into())))
            .child(boxed("tv-call__all").key("all").attr("follows", "end").attr("role", "log").attr("tabindex", "0").attr("aria-label", self.t("call.said")).child(boxed("tv-call__frame").child(list)))
    }

    fn item(&self, mine: bool, now: bool, at: Option<i64>) -> Node<CallMsg> {
        let class = match (mine, now) {
            (true, true) => "tv-call__one is-mine is-now",
            (true, false) => "tv-call__one is-mine",
            (false, true) => "tv-call__one is-now",
            (false, false) => "tv-call__one",
        };
        let who: Str = if mine { self.t("call.you").into() } else { self.who.clone() };
        boxed(class).child(boxed("tv-call__who").child(text("", who)).maybe(at.map(|at| text("tv-call__at", self.locale.day_and_clock(at).1))))
    }

    fn line(&self, line: &Line, last: bool) -> Option<Node<CallMsg>> {
        let own = &line.said;
        let speaks = self.now.as_ref().filter(|_| last);
        let is_empty = if own.mine { own.waits } else { line.words.is_empty() };
        // An answer without a word is told about where it can be asked again.
        if is_empty && !own.waits {
            return None;
        }
        let item = self.item(own.mine, speaks.is_some() || own.waits && (own.mine || last), own.at).key(own.id.clone());
        Some(match speaks {
            _ if is_empty && own.mine => item.child(text("tv-call__note", self.t("call.recognizes"))),
            _ if is_empty => item.child(boxed("tv-call__waits").child(parts::typing()).child(text("", self.t("call.prepares")))),
            Some(now) => item.child(boxed("tv-call__says is-spoken").all(line.words.iter().enumerate().map(|(nth, own)| word(now, nth, own)))),
            None => item.child(text("tv-call__says", if own.mine { own.says.clone() } else { line.words.join(" ").into() })),
        }
        .maybe(own.about.clone().map(|(title, says)| if says.is_empty() { boxed("tv-gist").child(text("", title)) } else { parts::note(Tone::Info, title, says, None) })))
    }
}

fn word(now: &Now, nth: usize, says: &str) -> Node<CallMsg> {
    let class = match (nth.cmp(&now.word), (now.from..now.to).contains(&nth)) {
        (Ordering::Less, false) => "tv-call__word is-said",
        (Ordering::Less, true) => "tv-call__word is-said is-near",
        (Ordering::Equal, _) => "tv-call__word is-heard is-near",
        (Ordering::Greater, true) => "tv-call__word is-near",
        (Ordering::Greater, false) => "tv-call__word",
    };
    // The space belongs to the word: it is lit too, and a line may break after it.
    text(class, format!("{says} "))
}
