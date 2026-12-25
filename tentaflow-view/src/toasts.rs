// =============================================================================
// File: tentaflow-view/src/toasts.rs
// Purpose: Short news in the corner: saved, not saved, removed with a way back.
//          Any control says it with `cx.say(..)`; the place around all of them
//          keeps one `Toasts` and gathers what was said. Good news goes away by
//          itself, bad news waits until somebody closes it.
// =============================================================================

use crate::data::Tone;
use crate::locale::Locale;
use crate::node::{boxed, icon, text, Kind, Node, On, Phase, Str};
use crate::parts::{Button, Weight};
use crate::run::{Cx, Effect};

/// More at once would cover the work.
const MOST: usize = 3;
const SHORT_MS: u32 = 4_500;
/// With something to read or to press.
const LONG_MS: u32 = 8_000;
/// After the pointer went away.
const AFTER_MS: u32 = 1_500;
const LEAVE_MS: u32 = 260;

/// One piece of news.
#[derive(Clone, Debug)]
pub struct Say<M> {
    pub tone: Tone,
    pub title: Str,
    pub says: Str,
    /// What can still be done about it: `Cofnij`.
    pub does: Option<(Str, M)>,
}

impl<M> Say<M> {
    pub fn new(tone: Tone, title: impl Into<Str>) -> Say<M> {
        Say { tone, title: title.into(), says: "".into(), does: None }
    }

    pub fn good(title: impl Into<Str>) -> Say<M> {
        Say::new(Tone::Good, title)
    }

    pub fn bad(title: impl Into<Str>) -> Say<M> {
        Say::new(Tone::Bad, title)
    }

    pub fn says(mut self, says: impl Into<Str>) -> Say<M> {
        self.says = says.into();
        self
    }

    pub fn does(mut self, label: impl Into<Str>, message: M) -> Say<M> {
        self.does = Some((label.into(), message));
        self
    }

    pub fn map<T>(self, wrap: impl Fn(M) -> T) -> Say<T> {
        Say { tone: self.tone, title: self.title, says: self.says, does: self.does.map(|(label, message)| (label, wrap(message))) }
    }
}

struct Toast<M> {
    id: u64,
    say: Say<M>,
    /// The same news came this many times.
    many: usize,
    /// Grows when the time begins again; an older one that comes is not it.
    turn: u32,
    /// Its time is over, but the pointer is on it.
    late: bool,
    leaves: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ToastsMsg {
    Over { id: u64, turn: u32 },
    Close(u64),
    /// The button of the news.
    Do(u64),
    Held(bool),
    Left(u64),
}

pub struct Toasts<M> {
    locale: Locale,
    all: Vec<Toast<M>>,
    next: u64,
    held: bool,
}

impl<M: Clone + 'static> Toasts<M> {
    pub fn new(locale: Locale) -> Toasts<M> {
        Toasts { locale, all: Vec::new(), next: 0, held: false }
    }

    pub fn speaks(&mut self, locale: Locale) {
        self.locale = locale;
    }

    /// The next person has nothing to do with what the last one was told.
    pub fn clear(&mut self) {
        self.all.clear();
        self.held = false;
    }

    /// Takes what was said in this update; called after everything else in it.
    pub fn gather(&mut self, cx: &mut Cx<M>, wrap: impl Fn(ToastsMsg) -> M + Copy) {
        for effect in std::mem::take(&mut cx.effects) {
            match effect {
                Effect::Say(say) => self.say(say, cx, wrap),
                other => cx.effects.push(other),
            }
        }
    }

    pub fn say(&mut self, say: Say<M>, cx: &mut Cx<M>, wrap: impl Fn(ToastsMsg) -> M + Copy) {
        cx.draw = true;
        // What can be taken back is always news of its own.
        let same = self.all.iter_mut().find(|toast| {
            let own = &toast.say;
            !toast.leaves && own.does.is_none() && say.does.is_none() && (own.tone, &own.title, &own.says) == (say.tone, &say.title, &say.says)
        });
        let id = match same {
            Some(toast) => {
                toast.many += 1;
                toast.late = false;
                toast.turn += 1;
                toast.id
            }
            None => {
                self.next += 1;
                self.all.push(Toast { id: self.next, say, many: 1, turn: 0, late: false, leaves: false });
                self.next
            }
        };
        self.count_down(id, None, cx, wrap);
        let stay = self.all.iter().filter(|toast| !toast.leaves).count();
        if let Some(oldest) = self.all.iter().find(|toast| !toast.leaves).filter(|_| stay > MOST).map(|toast| toast.id) {
            self.leave(oldest, cx, wrap);
        }
    }

    fn count_down(&mut self, id: u64, ms: Option<u32>, cx: &mut Cx<M>, wrap: impl Fn(ToastsMsg) -> M) {
        let Some(toast) = self.all.iter().find(|toast| toast.id == id) else { return };
        if toast.say.tone == Tone::Bad {
            return;
        }
        let ms = ms.unwrap_or(if toast.say.does.is_some() || !toast.say.says.is_empty() { LONG_MS } else { SHORT_MS });
        cx.after(ms, wrap(ToastsMsg::Over { id, turn: toast.turn }));
    }

    fn leave(&mut self, id: u64, cx: &mut Cx<M>, wrap: impl Fn(ToastsMsg) -> M) {
        if let Some(toast) = self.all.iter_mut().find(|toast| toast.id == id && !toast.leaves) {
            toast.leaves = true;
            cx.after(LEAVE_MS, wrap(ToastsMsg::Left(id)));
        }
    }

    /// Returns what the pressed button of the news asks for; the owner does it.
    pub fn update(&mut self, message: ToastsMsg, cx: &mut Cx<M>, wrap: impl Fn(ToastsMsg) -> M + Copy) -> Option<M> {
        match message {
            ToastsMsg::Over { id, turn } => {
                let held = self.held;
                match self.all.iter_mut().find(|toast| toast.id == id && toast.turn == turn) {
                    Some(toast) if held => {
                        toast.late = true;
                        cx.draw = false;
                    }
                    Some(_) => self.leave(id, cx, wrap),
                    None => cx.draw = false,
                }
            }
            ToastsMsg::Close(id) => self.leave(id, cx, wrap),
            ToastsMsg::Do(id) => {
                let does = self.all.iter().find(|toast| toast.id == id && !toast.leaves).and_then(|toast| toast.say.does.clone());
                self.leave(id, cx, wrap);
                return does.map(|(_, message)| message);
            }
            ToastsMsg::Held(held) => {
                self.held = held;
                cx.draw = false;
                if !held {
                    let late: Vec<u64> = self.all.iter_mut().filter_map(|toast| std::mem::take(&mut toast.late).then_some(toast.id)).collect();
                    for id in late {
                        self.count_down(id, Some(AFTER_MS), cx, wrap);
                    }
                }
            }
            ToastsMsg::Left(id) => {
                self.all.retain(|toast| toast.id != id);
                // What went away from under the pointer does not hold the rest.
                self.held &= !self.all.is_empty();
            }
        }
        None
    }

    /// Always in the tree, so that a reader of the screen hears what comes.
    pub fn view(&self, wrap: impl Fn(ToastsMsg) -> M + 'static) -> Node<M> {
        Node::new(Kind::Float, "tv-toasts")
            .key("toasts")
            .attr("role", "region")
            .attr("aria-label", self.locale.t("toasts"))
            .attr("aria-live", "polite")
            .all(self.all.iter().map(|toast| self.toast(toast)))
            .map(wrap)
    }

    fn toast(&self, toast: &Toast<M>) -> Node<ToastsMsg> {
        let id = toast.id;
        let say = &toast.say;
        let glyph = match say.tone {
            Tone::Good => "check-circle",
            Tone::Warn => "warning",
            Tone::Bad => "alert",
            _ => "info",
        };
        boxed(if toast.leaves { "tv-toast is-gone" } else { "tv-toast" }).key(id).child(
            boxed("tv-toast__in").child(
                boxed("tv-toast__line")
                    .attr("data-tone", say.tone.name())
                    .attr("role", if say.tone == Tone::Bad { "alert" } else { "status" })
                    .on(On::Hover, |event| Some(ToastsMsg::Held(event.phase == Phase::Start)))
                    .on(On::Key, move |event| (event.text == "Escape").then_some(ToastsMsg::Close(id)))
                    .child(icon(glyph))
                    .child(
                        boxed("tv-toast__words")
                            .child(boxed("tv-toast__title").child(text("", say.title.clone())).maybe((toast.many > 1).then(|| text("tv-toast__many", format!("×{}", toast.many)))))
                            .maybe((!say.says.is_empty()).then(|| text("tv-toast__says", say.says.clone()))),
                    )
                    .maybe(say.does.as_ref().map(|(label, _)| Node::new(Kind::Button, "tv-toast__do").child(text("", label.clone())).sends(On::Press, ToastsMsg::Do(id))))
                    .child(Button::new(self.locale.t("toast.close")).icon("x").bare().small().weight(Weight::Quiet).sends(ToastsMsg::Close(id))),
            ),
        )
    }
}
